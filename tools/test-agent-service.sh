#!/bin/sh
set -u

ROOT=$(cd "$(dirname "$0")/.." && pwd)
SUPERVISE=$ROOT/buildroot/board/cannoli/rootfs-overlay/usr/sbin/opendot-agent-supervise
KEYTOOL=$ROOT/tools/opendot-api-key.sh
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
check '[ "$(calls)" = "serve --interface wlan0 --listen 127.0.0.1:6053" ]' "without a key: plaintext on loopback, no mDNS"
check '! calls | grep -q -e 0.0.0.0 -e --mdns' "without a key nothing listens beyond loopback"
agent_pid=$(cat "$WORK/agent.pid")
stop_supervisor
check 'wait_for "grep -q terminated \"$WORK/calls\"" 30' "stopping the supervisor stops the agent"
check '! kill -0 "$agent_pid" 2> /dev/null' "no agent left behind"
check '[ ! -e "$WORK/supervise.pid" ]' "the PID file is removed"

rm -f "$WORK/calls"
printf 'not a key\n' > "$WORK/api.key"
start_supervisor
check 'wait_for "[ -s \"$WORK/calls\" ]" 30' "the agent starts at once when the address is settled"
check '[ "$(calls)" = "serve --interface wlan0 --listen 0.0.0.0:6053 --encryption-key-file $WORK/api.key --mdns wlan0" ]' "with a key file: encrypted, on the network, with mDNS"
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
check 'grep -q "status 7 after 0 s; starting again in 1 s" "$WORK/log"' "the first restart waits 1 s"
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

echo "$checks checks, $failures failed"
[ "$failures" -eq 0 ]
