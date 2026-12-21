#!/bin/sh
set -u

usage() {
	echo "usage: $0 [AGENT]" >&2
	echo "AGENT is an opendot-agent built for this host" >&2
	exit 2
}

[ "$#" -le 1 ] || usage
AGENT=${1:-}
SRC=$(cd "$(dirname "$0")" && pwd -P)/bench-supervise.rs
WORK=$(mktemp -d)
FAILS=0
CHECKS=0
PIDS=""

cleanup() {
	for pid in $PIDS; do
		kill -KILL "$pid" 2> /dev/null
	done
	rm -rf "$WORK"
}
trap cleanup EXIT INT TERM

pass() {
	CHECKS=$((CHECKS + 1))
	echo "ok: $1"
}

fail() {
	CHECKS=$((CHECKS + 1))
	FAILS=$((FAILS + 1))
	echo "FAIL: $1"
}

now_ms() {
	echo $(($(date +%s%N) / 1000000))
}

gone() {
	[ ! -r "/proc/$1/stat" ] && return 0
	case $(sed 's/^[^)]*) //' "/proc/$1/stat" 2> /dev/null) in
	Z*) return 0 ;;
	esac
	return 1
}

wait_gone() {
	n=0
	while [ "$n" -lt "$2" ]; do
		gone "$1" && return 0
		sleep 0.1
		n=$((n + 1))
	done
	gone "$1"
}

child_of() {
	sed -n 's/^bench-supervise: child \([0-9][0-9]*\) of supervisor.*/\1/p' "$1" | head -1
}

wait_child() {
	n=0
	while [ "$n" -lt 100 ]; do
		[ -n "$(child_of "$1")" ] && return 0
		sleep 0.05
		n=$((n + 1))
	done
	return 1
}

has() {
	grep -q -- "$2" "$1"
}

command -v rustc > /dev/null 2>&1 || {
	echo "rustc not found" >&2
	exit 2
}
rustc --edition 2024 -C opt-level=1 --cfg bench_test -o "$WORK/test" "$SRC" || exit 1
rustc --edition 2024 -C opt-level=1 -o "$WORK/fixed" "$SRC" || exit 1
rustc --edition 2024 -C opt-level=1 --cfg bench_mute -o "$WORK/mute" "$SRC" || exit 1
TEST=$WORK/test
FIXED=$WORK/fixed
MUTE=$WORK/mute

SENSORS=$WORK/sensors
rustc --edition 2024 -C opt-level=1 --cfg bench_sensors -o "$SENSORS" "$SRC" || exit 1
WAKE=$WORK/wake
rustc --edition 2024 -C opt-level=1 --cfg bench_wake -o "$WAKE" "$SRC" || exit 1
RING=$WORK/ring
rustc --edition 2024 -C opt-level=1 --cfg bench_ring -o "$RING" "$SRC" || exit 1
for pair in "test mute" "test sensors" "mute sensors" "test wake" "mute wake" "sensors wake" "test ring" "mute ring" "sensors ring" "wake ring"; do
	DESC="the $pair builds exclude each other"
	rustc --edition 2024 --cfg "bench_${pair% *}" --cfg "bench_${pair#* }" -o "$WORK/both" "$SRC" > "$WORK/conflict" 2>&1
	[ "$?" != 0 ] && [ ! -e "$WORK/both" ] && has "$WORK/conflict" "exclude each other" && pass "$DESC" || fail "$DESC"
done

DESC="a child that obeys TERM ends at the lifetime with status 124"
BENCH_PROGRAM=/bin/sh BENCH_LIFETIME_MS=1000 BENCH_GRACE_MS=3000 "$TEST" -c 'exec sleep 30' > /dev/null 2> "$WORK/t1.log"
rc=$?
[ "$rc" = 124 ] && has "$WORK/t1.log" "lifetime over, TERM" && ! has "$WORK/t1.log" "still there" && pass "$DESC" || fail "$DESC (status $rc)"

DESC="a child that ignores TERM is killed after the grace time, not before"
start=$(now_ms)
BENCH_PROGRAM=/bin/sh BENCH_LIFETIME_MS=1000 BENCH_GRACE_MS=2000 "$TEST" -c 'trap "" TERM; while :; do sleep 0.2; done' > /dev/null 2> "$WORK/t2.log"
rc=$?
elapsed=$(($(now_ms) - start))
[ "$rc" = 124 ] && [ "$elapsed" -ge 3000 ] && [ "$elapsed" -lt 4500 ] && has "$WORK/t2.log" "still there, KILL" && pass "$DESC ($elapsed ms)" || fail "$DESC ($elapsed ms, status $rc)"

DESC="the killed child is reaped"
gone "$(child_of "$WORK/t2.log")" && pass "$DESC" || fail "$DESC"

DESC="the exit status of the child passes through"
BENCH_PROGRAM=/bin/sh BENCH_LIFETIME_MS=5000 BENCH_GRACE_MS=1000 "$TEST" -c 'exit 7' > /dev/null 2>&1
[ "$?" = 7 ] && pass "$DESC" || fail "$DESC"

DESC="a program that cannot start gives status 125"
BENCH_PROGRAM=/nonexistent BENCH_LIFETIME_MS=1000 BENCH_GRACE_MS=1000 "$TEST" > /dev/null 2> "$WORK/t4.log"
[ "$?" = 125 ] && has "$WORK/t4.log" "cannot start" && pass "$DESC" || fail "$DESC"

DESC="the fixed build takes no arguments"
(cd "$WORK" && "$FIXED" serve > /dev/null 2> "$WORK/t5.log")
[ "$?" = 125 ] && has "$WORK/t5.log" "takes no arguments" && pass "$DESC" || fail "$DESC"

DESC="the fixed build without ./opendot-agent gives status 125"
mkdir "$WORK/empty"
(cd "$WORK/empty" && "$FIXED" > /dev/null 2> "$WORK/t6.log")
[ "$?" = 125 ] && has "$WORK/t6.log" "cannot start ./opendot-agent" && pass "$DESC" || fail "$DESC"

for kind in polite stubborn; do
	if [ "$kind" = polite ]; then
		script='exec sleep 60'
	else
		script='trap "" TERM HUP INT; while :; do sleep 0.2; done'
	fi
	BENCH_PROGRAM=/bin/sh BENCH_LIFETIME_MS=60000 BENCH_GRACE_MS=5000 "$TEST" -c "$script" > /dev/null 2> "$WORK/d-$kind.log" &
	sup=$!
	PIDS="$PIDS $sup"
	DESC="supervisor death with a $kind child: the child is known"
	wait_child "$WORK/d-$kind.log" && pass "$DESC" || fail "$DESC"
	pid=$(child_of "$WORK/d-$kind.log")
	kill -KILL "$sup"
	wait "$sup" 2> /dev/null
	DESC="supervisor death with a $kind child: the child dies within 1 s"
	if wait_gone "$pid" 10; then pass "$DESC"; else fail "$DESC"; kill -KILL "$pid" 2> /dev/null; fi
done

DESC="a supervisor killed before the child's exec leaves no child that runs"
rm -f "$WORK/marker"
BENCH_PROGRAM=/bin/sh BENCH_LIFETIME_MS=60000 BENCH_GRACE_MS=5000 BENCH_RACE_MS=1000 "$TEST" -c "touch $WORK/marker; exec sleep 61" > /dev/null 2> "$WORK/race.log" &
sup=$!
PIDS="$PIDS $sup"
sleep 0.3
kill -KILL "$sup"
wait "$sup" 2> /dev/null
sleep 1.7
n=0
for cmd in /proc/[0-9]*/cmdline; do
	case $( (tr '\0' ' ' < "$cmd") 2> /dev/null) in
	*"touch $WORK/marker"*) n=$((n + 1)) ;;
	esac
done
[ ! -e "$WORK/marker" ] && [ "$n" = 0 ] && pass "$DESC" || fail "$DESC"

DESC="stdin of the supervisor is the stdin of the child"
out=$(printf 'hello\n' | BENCH_PROGRAM=/bin/sh BENCH_LIFETIME_MS=5000 BENCH_GRACE_MS=1000 "$TEST" -c 'read x; echo "got $x"' 2> /dev/null)
[ "$out" = "got hello" ] && pass "$DESC" || fail "$DESC"

DESC="end of stdin reaches the child, the supervisor waits for the child"
out=$(: | BENCH_PROGRAM=/bin/sh BENCH_LIFETIME_MS=5000 BENCH_GRACE_MS=1000 "$TEST" -c 'cat > /dev/null; echo eof; sleep 1; echo after' 2> /dev/null)
[ "$out" = "eof
after" ] && pass "$DESC" || fail "$DESC"

DESC="end of stdin does not stop a child that outlives it, the lifetime does"
start=$(now_ms)
: | BENCH_PROGRAM=/bin/sh BENCH_LIFETIME_MS=1500 BENCH_GRACE_MS=1000 "$TEST" -c 'cat > /dev/null; exec sleep 30' > /dev/null 2> "$WORK/eof.log"
rc=$?
elapsed=$(($(now_ms) - start))
[ "$rc" = 124 ] && [ "$elapsed" -ge 1400 ] && [ "$elapsed" -lt 3000 ] && pass "$DESC ($elapsed ms)" || fail "$DESC ($elapsed ms, status $rc)"

for sig in TERM HUP INT; do
	BENCH_PROGRAM=/bin/sh BENCH_LIFETIME_MS=60000 BENCH_GRACE_MS=3000 "$TEST" -c 'exec sleep 60' > /dev/null 2> "$WORK/s-$sig.log" &
	sup=$!
	PIDS="$PIDS $sup"
	wait_child "$WORK/s-$sig.log"
	pid=$(child_of "$WORK/s-$sig.log")
	kill -"$sig" "$sup"
	wait "$sup"
	rc=$?
	DESC="SIG$sig to the supervisor sends TERM to the child and ends with the child's status"
	[ "$rc" = 143 ] && has "$WORK/s-$sig.log" "TERM to child $pid" && gone "$pid" && pass "$DESC" || fail "$DESC (status $rc)"
done

DESC="the fixed build starts the agent with exactly its arguments and a lifetime of 300 s"
mkdir "$WORK/fx"
cat > "$WORK/fx/opendot-agent" << 'EOF'
#!/bin/sh
printf '%s\n' "$@" > argv
EOF
chmod +x "$WORK/fx/opendot-agent"
(cd "$WORK/fx" && "$FIXED" > /dev/null 2> "$WORK/fx.log")
rc=$?
printf 'serve\n--mac\n02:00:00:00:00:01\n--listen\n127.0.0.1:26053\n--voice\nsynthetic\n--encryption-key-file\n./key\n' > "$WORK/fx/want"
[ "$rc" = 0 ] && cmp -s "$WORK/fx/argv" "$WORK/fx/want" && has "$WORK/fx.log" "lifetime 300 s, then TERM, KILL after 5 s" && pass "$DESC" || fail "$DESC (status $rc)"

DESC="the sensors build refuses arguments"
(cd "$WORK/empty" && "$SENSORS" serve > /dev/null 2> "$WORK/sensors.log")
[ "$?" = 125 ] && has "$WORK/sensors.log" "takes no arguments" && pass "$DESC" || fail "$DESC"

DESC="the sensors build only serves sensors under the fixed deadline"
(cd "$WORK/fx" && "$SENSORS" > /dev/null 2> "$WORK/sensors.log")
rc=$?
sed 's/^--voice$/--sensors/;s|^synthetic$|/sys|' "$WORK/fx/want" > "$WORK/fx/sensors"
[ "$rc" = 0 ] && cmp -s "$WORK/fx/argv" "$WORK/fx/sensors" && has "$WORK/sensors.log" "lifetime 300 s, then TERM, KILL after 5 s" && pass "$DESC" || fail "$DESC (status $rc)"

DESC="the wake build refuses arguments"
(cd "$WORK/empty" && "$WAKE" serve > /dev/null 2> "$WORK/wake.log")
[ "$?" = 125 ] && has "$WORK/wake.log" "takes no arguments" && pass "$DESC" || fail "$DESC"

DESC="the wake build uses the simulated input, model and four fixed clips under the deadline"
(cd "$WORK/fx" && "$WAKE" > /dev/null 2> "$WORK/wake.log")
rc=$?
printf 'serve\n--mac\n02:00:00:00:00:01\n--listen\n127.0.0.1:26053\n--voice\nsimulated-ul9\n--wake-word\n./model\n--simulated-speech\n./one.pcm\n--simulated-speech\n./two.pcm\n--simulated-speech\n./three.pcm\n--simulated-speech\n./four.pcm\n--encryption-key-file\n./key\n' > "$WORK/fx/wake"
[ "$rc" = 0 ] && cmp -s "$WORK/fx/argv" "$WORK/fx/wake" && has "$WORK/wake.log" "lifetime 300 s, then TERM, KILL after 5 s" && pass "$DESC" || fail "$DESC (status $rc)"

RD=$WORK/ring-dir
mkdir "$RD"
cat > "$RD/opendot-peripherals" << 'EOF'
#!/bin/sh
printf '%s\n' "$@" > argv
echo started > ran
exit "${FAKE_EXIT:-0}"
EOF
chmod +x "$RD/opendot-peripherals"

DESC="the ring build runs opendot-peripherals with exactly mute-ring and a lifetime of 75 s"
rm -f "$RD/argv" "$RD/ran"
(cd "$RD" && "$RING" > /dev/null 2> "$WORK/ring.log")
rc=$?
printf 'mute-ring\n' > "$RD/want"
[ "$rc" = 0 ] && cmp -s "$RD/argv" "$RD/want" && has "$WORK/ring.log" "lifetime 75 s, then TERM, KILL after 5 s" && pass "$DESC" || fail "$DESC (status $rc)"

DESC="the exit status of opendot-peripherals passes through the ring build"
(cd "$RD" && FAKE_EXIT=4 "$RING" > /dev/null 2>&1)
[ "$?" = 4 ] && pass "$DESC" || fail "$DESC"

for bad in "mute-ring" "serve" "mute-ring extra" "-h" "--help" "$(printf '\377')"; do
	rm -f "$RD/ran"
	(cd "$RD" && "$RING" $bad > /dev/null 2> "$WORK/ring-bad.log")
	rc=$?
	DESC="the ring build refuses the arguments '$bad' and starts nothing"
	[ "$rc" = 125 ] && has "$WORK/ring-bad.log" "takes no arguments" && [ ! -e "$RD/ran" ] && pass "$DESC" || fail "$DESC (status $rc)"
done

DESC="the ring build takes nothing from the environment"
rm -f "$RD/ran"
(cd "$RD" && BENCH_PROGRAM=/bin/false BENCH_LIFETIME_MS=1 BENCH_GRACE_MS=1 "$RING" > /dev/null 2> "$WORK/ring-env.log")
[ "$?" = 0 ] && [ -e "$RD/ran" ] && has "$WORK/ring-env.log" "lifetime 75 s" && pass "$DESC" || fail "$DESC"

DESC="the ring build without ./opendot-peripherals gives status 125"
(cd "$WORK/empty" && "$RING" > /dev/null 2> "$WORK/ring-noexe.log")
[ "$?" = 125 ] && has "$WORK/ring-noexe.log" "cannot start ./opendot-peripherals" && pass "$DESC" || fail "$DESC"

RING_PATH=$WORK/ring-pathdir
mkdir "$RING_PATH"
cp "$RD/opendot-peripherals" "$RING_PATH/opendot-peripherals"
DESC="the ring build ignores an opendot-peripherals in the path"
rm -f "$WORK/empty/ran"
(cd "$WORK/empty" && PATH="$RING_PATH:$PATH" "$RING" > /dev/null 2> "$WORK/ring-nopath.log")
[ "$?" = 125 ] && [ ! -e "$WORK/empty/ran" ] && has "$WORK/ring-nopath.log" "cannot start ./opendot-peripherals" && pass "$DESC" || fail "$DESC"

MD=$WORK/mute-dir
mkdir "$MD"
cat > "$MD/micprobe" << 'EOF'
#!/bin/sh
printf '%s\n' "$@" > argv
echo started > ran
exit "${FAKE_EXIT:-0}"
EOF
chmod +x "$MD/micprobe"

for mode in quiet presses; do
	if [ "$mode" = quiet ]; then
		probe_source=events-once
		schedule='--samples\n50\n--interval-ms\n100\n'
		seconds=20
	else
		probe_source=events-presses
		schedule=
		seconds=50
	fi
	rm -f "$MD/argv" "$MD/ran"
	(cd "$MD" && "$MUTE" "$mode" > /dev/null 2> "$WORK/m-$mode.log")
	rc=$?
	printf 'mute\n--input\n/dev/input/event0\n--source\n%s\n%b' "$probe_source" "$schedule" > "$MD/want"
	DESC="the mute build with $mode runs micprobe with exactly its fixed arguments and lifetime $seconds s"
	[ "$rc" = 0 ] && cmp -s "$MD/argv" "$MD/want" && has "$WORK/m-$mode.log" "lifetime $seconds s, then TERM, KILL after 5 s" && pass "$DESC" || fail "$DESC (status $rc)"
done

DESC="the exit status of micprobe passes through the mute build"
(cd "$MD" && FAKE_EXIT=4 "$MUTE" quiet > /dev/null 2>&1)
[ "$?" = 4 ] && pass "$DESC" || fail "$DESC"

for bad in "" "direct" "QUIET" "quiet presses" "--polarity" "--source" "-h" "quiet --polarity set-is-muted"; do
	rm -f "$MD/ran"
	(cd "$MD" && "$MUTE" $bad > /dev/null 2> "$WORK/bad.log")
	rc=$?
	DESC="the mute build refuses the arguments '$bad' and starts nothing"
	[ "$rc" = 125 ] && has "$WORK/bad.log" "quiet or presses" && [ ! -e "$MD/ran" ] && pass "$DESC" || fail "$DESC (status $rc)"
done

DESC="the mute build refuses an argument that is not text and starts nothing"
rm -f "$MD/ran"
(cd "$MD" && "$MUTE" "$(printf 'q\377')" > /dev/null 2> "$WORK/bad.log")
[ "$?" = 125 ] && [ ! -e "$MD/ran" ] && pass "$DESC" || fail "$DESC"

DESC="the mute build takes nothing from the environment"
rm -f "$MD/ran"
(cd "$MD" && BENCH_PROGRAM=/bin/false BENCH_LIFETIME_MS=1 BENCH_GRACE_MS=1 "$MUTE" quiet > /dev/null 2> "$WORK/env.log")
[ "$?" = 0 ] && [ -e "$MD/ran" ] && has "$WORK/env.log" "lifetime 20 s" && pass "$DESC" || fail "$DESC"

DESC="the mute build without ./micprobe gives status 125"
(cd "$WORK/empty" && "$MUTE" quiet > /dev/null 2> "$WORK/nomp.log")
[ "$?" = 125 ] && has "$WORK/nomp.log" "cannot start ./micprobe" && pass "$DESC" || fail "$DESC"

DESC="the mute build ignores a micprobe in the path"
mkdir "$WORK/pathdir"
cp "$MD/micprobe" "$WORK/pathdir/micprobe"
(cd "$WORK/empty" && PATH="$WORK/pathdir:$PATH" "$MUTE" quiet > /dev/null 2> "$WORK/nomp.log")
[ "$?" = 125 ] && [ ! -e "$WORK/empty/ran" ] && pass "$DESC" || fail "$DESC"

STUB=$WORK/stub-dir
mkdir "$STUB"
cat > "$STUB/micprobe" << 'EOF'
#!/bin/sh
trap "" TERM HUP INT
while :; do sleep 0.2; done
EOF
chmod +x "$STUB/micprobe"
SLOW=$WORK/slow-dir
mkdir "$SLOW"
cat > "$SLOW/micprobe" << 'EOF'
#!/bin/sh
exec sleep 120
EOF
chmod +x "$SLOW/micprobe"
start_q=$(now_ms)
(cd "$STUB" && "$MUTE" quiet > /dev/null 2> "$WORK/q-stub.log"; echo $? > "$WORK/q-stub.rc"; now_ms > "$WORK/q-stub.end") &
bg1=$!
PIDS="$PIDS $bg1"
start_p=$(now_ms)
(cd "$SLOW" && "$MUTE" presses > /dev/null 2> "$WORK/p-slow.log"; echo $? > "$WORK/p-slow.rc"; now_ms > "$WORK/p-slow.end") &
bg2=$!
PIDS="$PIDS $bg2"

for kind in polite stubborn; do
	if [ "$kind" = polite ]; then dir=$SLOW; else dir=$STUB; fi
	(cd "$dir" && exec "$MUTE" quiet < /dev/null > /dev/null 2> "$WORK/md-$kind.log") &
	sup=$!
	PIDS="$PIDS $sup"
	DESC="mute build, supervisor death with a $kind micprobe: the child is known"
	wait_child "$WORK/md-$kind.log" && pass "$DESC" || fail "$DESC"
	pid=$(child_of "$WORK/md-$kind.log")
	kill -KILL "$sup"
	wait "$sup" 2> /dev/null
	DESC="mute build, supervisor death with a $kind micprobe: the child dies within 1 s"
	if wait_gone "$pid" 10; then pass "$DESC"; else fail "$DESC"; kill -KILL "$pid" 2> /dev/null; fi
done

wait "$bg1" "$bg2"
elapsed=$(($(cat "$WORK/q-stub.end") - start_q))
DESC="mute build quiet: a micprobe that ignores TERM gets TERM at 20 s and KILL 5 s later, status 124"
[ "$(cat "$WORK/q-stub.rc")" = 124 ] && [ "$elapsed" -ge 24500 ] && [ "$elapsed" -lt 27500 ] && has "$WORK/q-stub.log" "lifetime over, TERM" && has "$WORK/q-stub.log" "still there, KILL" && pass "$DESC ($elapsed ms)" || fail "$DESC ($elapsed ms, status $(cat "$WORK/q-stub.rc"))"
DESC="mute build quiet: the killed micprobe is reaped"
gone "$(child_of "$WORK/q-stub.log")" && pass "$DESC" || fail "$DESC"
elapsed=$(($(cat "$WORK/p-slow.end") - start_p))
DESC="mute build presses: a micprobe that obeys TERM ends at 50 s with status 124"
[ "$(cat "$WORK/p-slow.rc")" = 124 ] && [ "$elapsed" -ge 49500 ] && [ "$elapsed" -lt 52000 ] && has "$WORK/p-slow.log" "lifetime over, TERM" && ! has "$WORK/p-slow.log" "still there" && pass "$DESC ($elapsed ms)" || fail "$DESC ($elapsed ms, status $(cat "$WORK/p-slow.rc"))"

if [ -n "$AGENT" ]; then
	DESC="the agent is an executable file"
	if [ -x "$AGENT" ]; then
		pass "$DESC"
	else
		fail "$DESC"
		AGENT=
	fi
fi

if [ -n "$AGENT" ]; then
	RUN=$WORK/agent
	mkdir -m 700 "$RUN"
	cp "$AGENT" "$RUN/opendot-agent"
	printf '02:00:00:00:00:01 %s\n' "$(head -c 32 /dev/urandom | base64 | tr -d '\n')" > "$RUN/key"
	chmod 600 "$RUN/key"
	listening() {
		grep -q ' 0100007F:65C5 .* 0A ' /proc/net/tcp 2> /dev/null
	}
	wait_listening() {
		n=0
		while [ "$n" -lt 100 ]; do
			listening && return 0
			sleep 0.05
			n=$((n + 1))
		done
		return 1
	}

	DESC="actual agent: the fixed arguments, the exe and the console through the supervisor's stdin"
	mkfifo "$RUN/in"
	(cd "$RUN" && exec "$FIXED" < "$RUN/in" > "$RUN/out" 2> "$RUN/err") &
	sup=$!
	PIDS="$PIDS $sup"
	exec 7> "$RUN/in"
	wait_child "$RUN/err"
	pid=$(child_of "$RUN/err")
	wait_listening
	exe=$(readlink "/proc/$pid/exe")
	cmd=$(tr '\0' ' ' < "/proc/$pid/cmdline")
	ppid=$(sed 's/^[^)]*) [A-Z] \([0-9]*\).*/\1/' "/proc/$pid/stat")
	printf 'status\n' >&7
	sleep 0.5
	[ "$exe" = "$RUN/opendot-agent" ] &&
		[ "$cmd" = "./opendot-agent serve --mac 02:00:00:00:00:01 --listen 127.0.0.1:26053 --voice synthetic --encryption-key-file ./key " ] &&
		[ "$ppid" = "$sup" ] && listening && has "$RUN/err" "voice: mute unknown, client no" && pass "$DESC" || fail "$DESC (exe $exe, parent $ppid)"

	DESC="actual agent: TERM sent to the verified pid ends it in order and the supervisor reports it"
	kill -TERM "$pid"
	wait "$sup"
	rc=$?
	exec 7>&-
	[ "$rc" = 0 ] && has "$RUN/err" "reaped: exit status: 0" && has "$RUN/err" "stopped" && pass "$DESC" || fail "$DESC (status $rc)"

	DESC="actual agent: end of stdin closes the console, the agent and the supervisor go on"
	(cd "$RUN" && exec "$FIXED" < /dev/null > "$RUN/out2" 2> "$RUN/err2") &
	sup=$!
	PIDS="$PIDS $sup"
	wait_child "$RUN/err2"
	pid=$(child_of "$RUN/err2")
	wait_listening
	sleep 1
	listening && ! gone "$pid" && kill -0 "$sup" && pass "$DESC" || fail "$DESC"

	DESC="actual agent: killing the supervisor kills the agent, its port is free again"
	kill -KILL "$sup"
	wait "$sup" 2> /dev/null
	if wait_gone "$pid" 10 && ! listening; then pass "$DESC"; else fail "$DESC"; kill -KILL "$pid" 2> /dev/null; fi

	DESC="actual agent: SIGHUP to the supervisor (lost terminal) ends the agent in order"
	(cd "$RUN" && exec "$FIXED" < /dev/null > "$RUN/out3" 2> "$RUN/err3") &
	sup=$!
	PIDS="$PIDS $sup"
	wait_child "$RUN/err3"
	pid=$(child_of "$RUN/err3")
	wait_listening
	kill -HUP "$sup"
	wait "$sup"
	rc=$?
	[ "$rc" = 0 ] && has "$RUN/err3" "reaped: exit status: 0" && gone "$pid" && pass "$DESC" || fail "$DESC (status $rc)"

	DESC="actual agent: the lifetime ends it with TERM, status 124"
	(cd "$RUN" && BENCH_PROGRAM=./opendot-agent BENCH_LIFETIME_MS=2000 BENCH_GRACE_MS=5000 "$TEST" serve --mac 02:00:00:00:00:01 --listen 127.0.0.1:26053 --voice synthetic --encryption-key-file ./key < /dev/null > "$RUN/out4" 2> "$RUN/err4")
	rc=$?
	[ "$rc" = 124 ] && has "$RUN/err4" "lifetime over, TERM" && has "$RUN/err4" "reaped: exit status: 0" && ! has "$RUN/err4" "still there" && pass "$DESC" || fail "$DESC (status $rc)"

	DESC="actual agent: nothing is left listening"
	if listening; then fail "$DESC"; else pass "$DESC"; fi
fi

echo
if [ "$FAILS" = 0 ]; then
	echo "PASS: $CHECKS checks"
else
	echo "FAIL: $FAILS of $CHECKS checks"
	exit 1
fi
