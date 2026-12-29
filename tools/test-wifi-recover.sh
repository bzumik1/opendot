#!/bin/sh
set -u

ROOT=$(cd "$(dirname "$0")/.." && pwd)
SCRIPT=$ROOT/buildroot/board/cannoli/rootfs-overlay/usr/sbin/opendot-wifi-recover
SHELL_UNDER_TEST=${SHELL_UNDER_TEST:-sh}
SSID=TestNet-Example
OTHER=Neighbour-Example
ABSENT=opendot-absent-ap
REAL_SLEEP=$(command -v sleep)
FAILS=0
TESTS=0
CASES=0

WORK=$(mktemp -d "${TMPDIR:-/tmp}/wifi-recover-test.XXXXXX")
trap 'for f in "$WORK"/case-*/runner; do [ -e "$f" ] && kill -CONT "$(cat "$f")" 2> /dev/null; done; rm -rf "$WORK"' EXIT

stubs() {
	mkdir -p "$WORK/bin" "$WORK/realbin"
	cat > "$WORK/bin/wpa_cli" << EOF
#!/bin/sh
while [ \$# -gt 0 ]; do
	case "\$1" in -p | -i) shift 2 ;; *) break ;; esac
done
echo "wpa_cli \$*" >> "\$T/calls"
[ -e "\$T/wpa/hang_forever" ] && exec $REAL_SLEEP 60
[ -e "\$T/wpa/hung" ] && exit 1
[ -e "\$T/wpa/status_silent" ] && [ "\$1" = status ] && exit 1
case "\$1" in
status) printf 'bssid=00:11:22:33:44:55\nssid=TestNet-Example\nwpa_state=%s\nip_address=192.0.2.10\naddress=02:00:00:00:00:01\n' "\$(cat "\$T/wpa/state")" ;;
scan_results) printf 'bssid / frequency / signal level / flags / ssid\n'; cat "\$T/wpa/scan" 2> /dev/null ;;
list_networks) printf 'network id / ssid / bssid / flags\n'; cat "\$T/wpa/networks" ;;
scan) cat "\$T/wpa/scan_reply" 2> /dev/null || echo OK ;;
reconfigure) cat "\$T/wpa/reconfigure_reply" 2> /dev/null || echo OK ;;
*) echo OK ;;
esac
EOF
	cat > "$WORK/bin/ip" << EOF
#!/bin/sh
echo "ip \$*" >> "\$T/calls"
[ -e "\$T/ip_hang" ] && exec $REAL_SLEEP 60
case "\$*" in
"-4 addr show dev wlan0") [ -e "\$T/ipv4" ] && echo "    inet 192.0.2.10/24 brd 192.0.2.255 scope global wlan0" ;;
"link set wlan0 down" | "link set wlan0 up")
	hook=\$T/hook_\$4
	n=\$(grep -c "^ip link set wlan0 \$4" "\$T/calls")
	if [ -e "\$hook" ]; then . "\$hook"; else . "\$T/../link_\$4"; fi
	;;
esac
exit 0
EOF
	cat > "$WORK/link_down" << 'EOF'
if [ "$(cat "$T/sys/wlan0/flags")" = 0x1003 ]; then
	cat "$T/wpa/state" > "$T/state_before_down"
	echo 0x1002 > "$T/sys/wlan0/flags"
	echo INTERFACE_DISABLED > "$T/wpa/state"
	printf 'Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\n' > "$T/proc/net/route"
fi
EOF
	cat > "$WORK/link_up" << EOF
if [ "\$(cat "\$T/sys/wlan0/flags")" = 0x1002 ]; then
	echo 0x1003 > "\$T/sys/wlan0/flags"
	cat "\$T/state_before_down" > "\$T/wpa/state"
	if [ -e "\$T/ap_back" ]; then
		echo COMPLETED > "\$T/wpa/state"
		printf '00:11:22:33:44:55\t2412\t-50\t[WPA2-PSK-CCMP][ESS]\t%s\n' "$SSID" > "\$T/wpa/scan"
		echo "\$(cut -d. -f1 "\$T/proc/uptime")" > "\$T/associated_at"
	fi
fi
EOF
	cat > "$WORK/bin/wpa_supplicant" << 'EOF'
#!/bin/sh
echo "wpa_supplicant $*" >> "$T/calls"
[ -e "$T/hook_start" ] && . "$T/hook_start"
[ -e "$T/wpa_start_fails" ] && exit 1
if [ -e "$T/wpa/recovers_on_start" ]; then
	rm -f "$T/wpa/hung"
	echo COMPLETED > "$T/wpa/state"
fi
pid=$(( $(cat "$T/nextpid") + 1 ))
echo "$pid" > "$T/nextpid"
mkdir -p "$T/proc/$pid"
echo wpa_supplicant > "$T/proc/$pid/comm"
while [ $# -gt 0 ]; do
	[ "$1" = -P ] && echo "$pid" > "$2"
	shift
done
exit 0
EOF
	cat > "$WORK/bin/fakekill" << 'EOF'
#!/bin/sh
echo "kill $*" >> "$T/calls"
[ -e "$T/hook_kill" ] && . "$T/hook_kill"
[ -e "$T/kill_fails_${1#-}" ] && exit 1
case "$1" in
-USR1)
	if [ -e "$T/dhcp_ack" ]; then
		touch "$T/ipv4"
		printf 'Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\nwlan0\t00000000\t010200C0\t0003\t0\t0\t0\t00000000\n' > "$T/proc/net/route"
		echo lease >> "$T/leases"
	fi
	exit 0
	;;
-USR2)
	rm -f "$T/ipv4"
	printf 'Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\n' > "$T/proc/net/route"
	exit 0
	;;
-*) exit 0 ;;
esac
[ -e "$T/kill_ignored" ] || rm -rf "$T/proc/$1"
EOF
	cat > "$WORK/bin/arping" << 'EOF'
#!/bin/sh
echo "arping $*" >> "$T/calls"
[ -e "$T/hook_arping" ] && . "$T/hook_arping"
[ -e "$T/gateway_answers" ]
EOF
	cat > "$WORK/bin/sleep" << 'EOF'
#!/bin/sh
case "$1" in *.*) ;; *) echo "sleep $1" >> "$T/calls" ;; esac
[ "$1" = 2 ] && [ -e "$T/hook_window" ] && . "$T/hook_window"
if [ "$1" = 15 ] && [ -p "$T/next" ]; then
	echo > "$T/checked"
	[ "$(timeout 60 cat "$T/next")" = check ] || kill "$PPID"
fi
exit 0
EOF
	cat > "$WORK/bin/opendot-agent" << 'EOF'
#!/bin/sh
echo "opendot-agent $*" >> "$T/calls"
[ -e "$T/publish_fails" ] && exit 1
exit 0
EOF
	for cmd in reboot halt poweroff udhcpc rmmod modprobe; do
		printf '#!/bin/sh\necho "%s $*" >> "$T/calls"\n' "$cmd" > "$WORK/bin/$cmd"
	done
	chmod +x "$WORK/bin/"*
	for f in "$WORK/bin/"*; do
		[ "${f##*/}" = sleep ] || cp "$f" "$WORK/realbin/"
	done
}

setup() {
	CASES=$((CASES + 1))
	T=$WORK/case-$CASES
	rm -rf "$T"
	mkdir -p "$T/run" "$T/proc/net" "$T/proc/1" "$T/proc/100" "$T/proc/200" "$T/wpa" "$T/sys/wlan0"
	export T
	echo 0x1003 > "$T/sys/wlan0/flags"
	echo 3 > "$T/sys/wlan0/ifindex"
	echo opendot-watchdo > "$T/proc/1/comm"
	printf 'ELF...opendot-watchdogd: network lost for %%d s, rebooting once...' > "$T/proc/1/exe"
	echo wpa_supplicant > "$T/proc/100/comm"
	echo udhcpc > "$T/proc/200/comm"
	echo 100 > "$T/run/wpa_supplicant.pid"
	echo 200 > "$T/run/udhcpc.pid"
	echo 300 > "$T/nextpid"
	write_conf "$SSID"
	printf '0\t%s\tany\t[CURRENT]\n' "$SSID" > "$T/wpa/networks"
	echo COMPLETED > "$T/wpa/state"
	printf '00:11:22:33:44:55\t2412\t-50\t[WPA2-PSK-CCMP][ESS]\t%s\n00:11:22:33:44:66\t2437\t-70\t[WPA2-PSK-CCMP][ESS]\t%s\n' "$SSID" "$OTHER" > "$T/wpa/scan"
	touch "$T/ipv4" "$T/gateway_answers" "$T/dhcp_ack"
	route_up
	: > "$T/calls"
	: > "$T/kmsg"
	cfg_sum=$(cksum < "$T/run/wpa_supplicant.conf")
}

write_conf() {
	printf 'ctrl_interface=DIR=/run/wpa_supplicant\nupdate_config=0\nnetwork={\n\tscan_ssid=1\n\tssid="%s"\n\tpsk="example-passphrase"\n}\n' "$1" > "$T/run/wpa_supplicant.conf"
}

route_up() {
	printf 'Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\nwlan0\t00000000\t010200C0\t0003\t0\t0\t0\t00000000\n' > "$T/proc/net/route"
}

route_down() {
	printf 'Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\n' > "$T/proc/net/route"
}

disassociate_no_scan() {
	echo SCANNING > "$T/wpa/state"
	: > "$T/wpa/scan"
	printf '1\t%s\tany\t\n' "$SSID" > "$T/wpa/networks"
}

scans_stuck() {
	disassociate_no_scan
	echo FAIL-BUSY > "$T/wpa/scan_reply"
}

disassociate_ap_missing() {
	echo SCANNING > "$T/wpa/state"
	printf '00:11:22:33:44:66\t2437\t-70\t[WPA2-PSK-CCMP][ESS]\t%s\n' "$OTHER" > "$T/wpa/scan"
}

associate() {
	echo COMPLETED > "$T/wpa/state"
	printf '00:11:22:33:44:55\t2412\t-50\t[WPA2-PSK-CCMP][ESS]\t%s\n' "$SSID" > "$T/wpa/scan"
}

with_step_env() {
	step_path=$1
	shift
	PATH="$step_path:$PATH" OPENDOT_WIFI_RUN="$T/run" OPENDOT_WIFI_CTRL="$T/ctrl" OPENDOT_PROC="$T/proc" \
		OPENDOT_SYSNET="$T/sys" OPENDOT_KMSG="$T/kmsg" OPENDOT_KILL="$WORK/bin/fakekill" \
		OPENDOT_WIFI_CALL_SECONDS="${CALL_SECONDS:-10}" "$@"
}

run_step() {
	with_step_env "$1" $SHELL_UNDER_TEST "$SCRIPT" step
}

supervise() {
	mkdir -p "$T/bin"
	mkfifo "$T/next" "$T/checked"
}

tell_supervisor() {
	timeout 60 sh -c 'echo "$1" > "$2"' sh "$1" "$T/next"
}

supervised_check() {
	if [ -e "$T/supervisor" ]; then
		tell_supervisor check
	else
		with_step_env "$T/bin:$WORK/bin" $SHELL_UNDER_TEST "$SCRIPT" run &
		echo $! > "$T/supervisor"
	fi
	timeout 60 cat "$T/checked" > /dev/null || check "the supervisor finishes its check" no yes
}

supervisor_pid() {
	cut -d' ' -f1 "$T/run/recover.beat"
}

kill_supervisor() {
	kill -9 "$(supervisor_pid)"
	wait "$(cat "$T/supervisor")" 2> /dev/null
	rm "$T/supervisor"
}

release_orphaned_sleep() {
	tell_supervisor check
}

step_beside() {
	echo "$1.42 9999.00" > "$T/proc/uptime"
	run_step "$WORK/bin" 2> "$T/said"
	step_rc=$?
}

seen_by_step() {
	cat "$T/calls" "$T/run/recover.state" "$T/run/recover.log" | cksum
}

lock_state() {
	if flock -n "$T/run/recover.run" true; then echo free; else echo held; fi
}

lock_files_of() {
	find "/proc/$1/fd" -type l -exec readlink {} + 2> /dev/null | grep -cE '/run/recover\.(lock|run)$'
}

stop_supervisor() {
	[ -e "$T/supervisor" ] || return 0
	tell_supervisor stop
	wait "$(cat "$T/supervisor")" 2> /dev/null
	rm "$T/supervisor"
}

at() {
	echo "$1.42 9999.00" > "$T/proc/uptime"
	if [ -p "$T/next" ]; then supervised_check; else run_step "$WORK/bin"; fi
}

hook() {
	printf '%s\n' "$2" > "$T/hook_$1"
}

fail_signal() {
	touch "$T/kill_fails_$1"
}

heal_signal() {
	rm -f "$T/kill_fails_$1"
}

stale_lease_before_release() {
	setup
	at 600
	rm "$T/gateway_answers"
	run_until 615 780 15
}

lease_usable_again() {
	touch "$T/ipv4" "$T/gateway_answers"
	route_up
}

hold_at_gate() {
	hook arping "rm -f '$T/hook_arping'; touch '$T/run/recover-hold'"
	at "$1"
	rm "$T/run/recover-hold"
}

kill_step_at_handshake() {
	with_step_env "$1" $SHELL_UNDER_TEST -c 'echo $$ > "$T/step.pid"; exec "$@"' sh $SHELL_UNDER_TEST "$SCRIPT" step 2> /dev/null &
	launcher=$!
	waited=0
	while [ ! -e "$T/at_decision" ] && [ "$waited" -lt 100 ]; do
		"$REAL_SLEEP" 0.1
		waited=$((waited + 1))
	done
	step_pid=$(cat "$T/step.pid" 2> /dev/null)
	case "$step_pid" in
	"" | *[!0-9]* | "$$" | "$launcher") ;;
	*) [ -e "$T/at_decision" ] && kill -9 "$step_pid" ;;
	esac
	wait "$launcher"
	step_rc=$?
	touch "$T/decision_ack"
	waited=0
	until flock -n "$T/run/recover.lock" true || [ "$waited" -ge 100 ]; do
		"$REAL_SLEEP" 0.1
		waited=$((waited + 1))
	done
}

link() {
	cat "$T/sys/wlan0/flags"
}

someone_takes_link_down() {
	sh "$WORK/link_down"
}

ups() {
	count '^ip link set wlan0 up'
}

to_first_cycle() {
	setup
	at 600
	scans_stuck
	run_until 615 900
}

runner_reports() {
	kill -CONT "$(cat "$T/runner")"
	rm "$T/runner"
	for _ in 1 2 3 4 5 6 7 8 9 10; do
		[ -n "$(find "$T/run" -name 'call.*.rc')" ] && return 0
		"$REAL_SLEEP" 0.2
	done
}

run_until() {
	from=$1
	to=$2
	by=${3:-30}
	s=$from
	while [ "$s" -le "$to" ]; do
		at "$s"
		s=$((s + by))
	done
}

count() {
	grep -c -- "$1" "$T/calls"
}

logged() {
	grep -c -- "$1" "$T/run/recover.log"
}

logged_at() {
	grep -- "$1" "$T/run/recover.log" | grep -v 'hold: would' | head -n 1 | cut -d' ' -f1
}

state_value() {
	sed -n "s/^$1=//p" "$T/run/recover.state"
}

first_kill() {
	grep '^kill' "$T/calls" | head -n 1
}

markers() {
	find "$T/run" -type f -name 'improv-*' | sed 's|.*/||' | sort | tr '\n' ' ' | sed 's/ $//'
}

actions() {
	grep -cE '^(wpa_cli (scan|reassociate)$|ip link|wpa_supplicant |kill )' "$T/calls"
}

check() {
	TESTS=$((TESTS + 1))
	if [ "$2" != "$3" ]; then
		echo "FAIL [$CASE] $1: expected '$3', got '$2'"
		FAILS=$((FAILS + 1))
	fi
}

check_le() {
	TESTS=$((TESTS + 1))
	if [ "$2" -gt "$3" ]; then
		echo "FAIL [$CASE] $1: expected at most '$3', got '$2'"
		FAILS=$((FAILS + 1))
	fi
}

common_checks() {
	stop_supervisor
	check "no reboot or driver reload" "$(grep -cE '^(reboot|halt|poweroff|rmmod|modprobe)' "$T/calls")" 0
	check "no second udhcpc" "$(count '^udhcpc')" 0
	check "runtime configuration unchanged" "$(cksum < "$T/run/wpa_supplicant.conf")" "$cfg_sum"
	check "no configuration written by wpa_cli" "$(grep -cE 'wpa_cli (save_config|set_network|add_network|remove_network|enable_network|disable_network)' "$T/calls")" 0
	check "reconfigure requests" "$(count '^wpa_cli reconfigure$')" "${1:-0}"
	check "logs carry no SSID" "$(cat "$T/run/recover.log" "$T/kmsg" 2> /dev/null | grep -c -e "$SSID" -e "$OTHER" -e "$ABSENT")" 0
	check "logs carry no address" "$(cat "$T/run/recover.log" "$T/kmsg" 2> /dev/null | grep -cE '([0-9a-f]{2}:){5}|192\.0\.2\.')" 0
	check "no temporary files left" "$(find "$T/run" -name 'call.*' -o -name 'act.out' -o -name 'link-restore*' | wc -l | tr -d ' ')" 0
}

stubs

CASE=healthy
setup
run_until 200 4000 60
check "no actions" "$(actions)" 0
check "silent log" "$(wc -l < "$T/run/recover.log" | tr -d ' ')" 1
common_checks

CASE=bench-c1-scan-stuck
setup
at 600
scans_stuck
run_until 615 3600
check "wpa_state reaches the log" "$(logged 'state scan-stuck (wpa_state SCANNING, scan results 0)')" 1
check "first class logged with its state" "$(logged 'state no-scan (wpa_state SCANNING, scan results 0)')" 1
check "three supplicant restarts in the episode" "$(count '^wpa_supplicant ')" 3
check "restart uses the runtime file" "$(grep '^wpa_supplicant ' "$T/calls" | grep -c -- "-c $T/run/wpa_supplicant.conf")" 3
check "old supplicant stopped first" "$(count '^kill 100$')" 1
check "restart cap logged" "$(logged 'no further wpa_supplicant restarts')" 1
cycles=$(count '^ip link set wlan0 down')
check_le "link cycles stay under the cap" "$cycles" 12
check_le "link cycles keep going until the watchdog limit" 9 "$cycles"
check "no DHCP signals while disassociated" "$(count '^kill -USR')" 0
common_checks

CASE=stuck-scan-ap-back-at-900s
setup
at 600
scans_stuck
run_until 615 1515
touch "$T/ap_back"
run_until 1530 2400
check "associated again" "$(grep -c 'state associated' "$T/run/recover.log")" 2
check_le "seconds from the AP's return to association" "$(($(cat "$T/associated_at") - 1515))" 315
check "lease renewed after reassociation" "$(count '^kill -USR1 200$')" 1
check "lease came back" "$(grep -c lease "$T/leases")" 1
common_checks

CASE=no-aps-in-range
setup
at 600
disassociate_no_scan
run_until 615 3600
check "class no-aps" "$(logged 'state no-aps')" 1
check "no supplicant restarts in empty air" "$(count '^wpa_supplicant ')" 0
check "reassociation only inside link cycles in empty air" "$(count '^wpa_cli reassociate$')" "$(count '^ip link set wlan0 down')"
check_le "scans continue" 40 "$(count '^wpa_cli scan$')"
check_le "link cycles continue" 9 "$(count '^ip link set wlan0 down')"
common_checks

CASE=ap-outage
setup
at 600
disassociate_ap_missing
run_until 615 8000 120
check "no actions during an AP outage" "$(actions)" 0
associate
at 8015
check "renew after the AP returns" "$(count '^kill -USR1 200$')" 1
common_checks

CASE=visible-not-associating
setup
at 600
echo ASSOCIATING > "$T/wpa/state"
run_until 615 1700
check "class logged" "$(logged 'state no-association (wpa_state ASSOCIATING, scan results 2)')" 1
check "standalone reassociations repeat" "$(($(count '^wpa_cli reassociate$') - $(count '^ip link set wlan0 down')))" 4
check "link cycles" "$(count '^ip link set wlan0 down')" 3
check "one restart by 1700 s" "$(count '^wpa_supplicant ')" 1
common_checks

CASE=runtime-set-network-simulation
setup
at 600
scans_stuck
printf '0\t%s\tany\t\n' "$ABSENT" > "$T/wpa/networks"
run_until 615 3600
check "no restart over a runtime change" "$(count '^wpa_supplicant ')" 0
check "reason logged" "$(logged 'networks in memory differ from the runtime file')" 3
check_le "link cycles still run" 9 "$(count '^ip link set wlan0 down')"
common_checks

CASE=changed-network-then-unresponsive
setup
supervise
scans_stuck
printf '0\t%s\tany\t\n' "$ABSENT" > "$T/wpa/networks"
at 615
touch "$T/wpa/hung"
run_until 630 4500
check "no restart after a known runtime change" "$(count '^kill 100$')" 0
check "put off while memory cannot be read" "$(logged 'networks in memory cannot be read, put off')" 4
common_checks

two_networks() {
	setup
	echo ASSOCIATING > "$T/wpa/state"
	printf "network={\n$1\n}\nnetwork={\nssid=\"%s\"\n}\n" "$OTHER" > "$T/run/wpa_supplicant.conf"
	cfg_sum=$(cksum < "$T/run/wpa_supplicant.conf")
	printf '0\t%s\tany\t%s\n1\t%s\tany\t%s\n' "$SSID" "$2" "$OTHER" "$3" > "$T/wpa/networks"
	at 615
	at 1215
}

CASE=swapped-disabled-flags
two_networks "ssid=\"$SSID\"\ndisabled=1" "" "[DISABLED]"
check "disabled flag must match each network" "$(count '^kill 100$')" 0
check "reason logged" "$(logged 'networks in memory differ from the runtime file')" 1
common_checks

CASE=matching-disabled-flags
two_networks "ssid=\"$SSID\"\ndisabled=1" "[DISABLED]" ""
check "matching flags allow the restart" "$(count '^kill 100$')" 1
common_checks

CASE=disabled-flag-before-ssid
two_networks "disabled=1\nssid=\"$SSID\"" "[DISABLED]" ""
check "matching flags allow the restart" "$(count '^kill 100$')" 1
common_checks

CASE=file-swap-simulation-survives-restart
setup
write_conf "$ABSENT"
cfg_sum=$(cksum < "$T/run/wpa_supplicant.conf")
at 600
scans_stuck
printf '0\t%s\tany\t\n' "$ABSENT" > "$T/wpa/networks"
run_until 615 2400
check "restarts allowed" "$(count '^wpa_supplicant ')" 2
check "still disassociated after the restarts" "$(cat "$T/wpa/state")" SCANNING
check "never associated" "$(logged 'state associated')" 1
common_checks

CASE=disabled-network-respected
setup
at 600
echo SCANNING > "$T/wpa/state"
printf '0\t%s\tany\t[DISABLED]\n' "$SSID" > "$T/wpa/networks"
run_until 615 2000
echo DISCONNECTED > "$T/wpa/state"
run_until 2015 3000
echo INTERFACE_DISABLED > "$T/wpa/state"
run_until 3015 3600
check "no actions while disabled or disconnected" "$(actions)" 0
check "class stopped" "$(logged 'state stopped')" 1
common_checks

CASE=restart-start-fails
setup
at 600
scans_stuck
touch "$T/wpa_start_fails"
run_until 615 1300
check "three start attempts" "$(count '^wpa_supplicant ')" 3
check "failure logged" "$(logged 'did not start in 3 attempts')" 1
check "seconds slept between stop and the last attempt" "$(sed -n '/^kill 100$/,$p' "$T/calls" | grep -c '^sleep 1$')" 3
run_until 1315 3600
check "no further restarts in this boot" "$(count '^wpa_supplicant ')" 3
check "left to the watchdog" "$(logged 'left to the watchdog')" 1
common_checks

CASE=supplicant-does-not-stop
setup
at 600
scans_stuck
touch "$T/kill_ignored"
run_until 615 1300
check "no second instance" "$(count '^wpa_supplicant ')" 0
check "logged" "$(logged 'did not stop')" 1
common_checks

CASE=old-watchdog-observe-only
setup
printf 'ELF...healthy...' > "$T/proc/1/exe"
at 600
scans_stuck
run_until 615 3600
check "no actions without the PR 22 watchdog" "$(actions)" 0
check "logged once" "$(logged 'not found; observing only')" 1
common_checks

CASE=route-lost-in-cycle-and-lost-ack
setup
at 600
scans_stuck
run_until 615 900
touch "$T/ap_back"
rm "$T/dhcp_ack"
run_until 915 975 15
check "link down removed the default route" "$(grep -c '^wlan0' "$T/proc/net/route")" 0
check "renew sent at reassociation" "$(count '^kill -USR1 200$')" 1
renewed=$(cut -d' ' -f1 "$T/run/recover.log" | sed -n "$(grep -n 'renewing the lease after reassociation' "$T/run/recover.log" | cut -d: -f1)p")
run_until 990 $((renewed + 165)) 15
check "no release before 180 s" "$(count '^kill -USR2 200$')" 0
touch "$T/dhcp_ack"
run_until $((renewed + 180)) $((renewed + 240)) 15
check "release and renew after the lost ACK" "$(count '^kill -USR2 200$')" 1
check "route restored" "$(grep -c '^wlan0' "$T/proc/net/route")" 1
check "recovery logged" "$(logged 'lease and gateway usable again')" 1
common_checks

CASE=stale-lease
setup
at 600
rm "$T/gateway_answers"
run_until 615 2700
check "renew after 60 s" "$(logged 'usable lease for 6[0-9] s, renewing')" 1
check "release and renew after 180 s" "$(count '^kill -USR2 200$')" 1
check "renews: first, after release, then spaced" "$(count '^kill -USR1 200$')" 3
check "no Wi-Fi actions while associated" "$(grep -cE '^(wpa_cli (scan|reassociate)$|ip link|wpa_supplicant )' "$T/calls")" 0
touch "$T/gateway_answers"
at 2715
check "recovery logged" "$(logged 'lease and gateway usable again')" 1
common_checks

CASE=connect-running
setup
mkdir -p "$T/proc/400"
printf '/bin/sh\000/etc/init.d/S41wifi\000start\000' > "$T/proc/400/cmdline"
echo 400 > "$T/run/connect.pid"
scans_stuck
run_until 15 3000 60
check "no actions while S41wifi connects" "$(actions)" 0
common_checks

CASE=hold
setup
at 600
touch "$T/run/recover-hold"
scans_stuck
run_until 615 1300
check "no actions under hold" "$(actions)" 0
check_le "decisions logged" 5 "$(logged 'hold: would')"
rm "$T/run/recover-hold"
run_until 1315 1500 15
check "restart budget kept under hold" "$(count '^wpa_supplicant ')" 1
common_checks

CASE=hold-keeps-cycle-budget
setup
at 600
scans_stuck
at 615
touch "$T/run/recover-hold"
run_until 630 4500 15
check "no link cycle under hold" "$(count '^ip link set wlan0 down')" 0
check "cycle budget kept under hold" "$(state_value cycles)" 0
rm "$T/run/recover-hold"
run_until 4515 5400 15
check_le "link cycles resume after the hold" 2 "$(count '^ip link set wlan0 down')"
check_le "link cycles stay under the cap" "$(count '^ip link set wlan0 down')" 12
common_checks

CASE=hold-over-reassociation-then-unusable-lease
setup
at 600
scans_stuck
run_until 615 645 15
touch "$T/run/recover-hold"
rm "$T/gateway_answers"
at 660
associate
run_until 675 1560 15
check "no DHCP signal under hold" "$(count '^kill -USR')" 0
check "reassociation renewal logged once" "$(logged 'hold: would renew the lease after reassociation')" 1
check "DHCP progress kept under hold" "$(state_value renew_done)$(state_value rebind_done)$(state_value next_dhcp)" 000
rm "$T/run/recover-hold"
run_until 1575 1800 15
check "renew 60 s after the hold" "$(logged_at 'usable lease for 60 s, renewing')" 1635
check "release 180 s after the hold" "$(logged_at 'releasing and renewing')" 1755
check "renew comes first" "$(first_kill)" "kill -USR1 200"
common_checks

CASE=short-hold-over-reassociation
setup
at 600
scans_stuck
run_until 615 645 15
rm "$T/gateway_answers"
touch "$T/run/recover-hold"
at 660
associate
run_until 675 750 15
check "no DHCP signal under hold" "$(count '^kill -USR')" 0
check "reassociation renewal logged once" "$(logged 'hold: would renew the lease after reassociation')" 1
rm "$T/run/recover-hold"
run_until 765 1100 15
check "renew 60 s after the hold" "$(logged_at 'usable lease for 60 s, renewing')" 825
check "release 180 s after the hold" "$(logged_at 'releasing and renewing')" 945
check "renew comes first" "$(first_kill)" "kill -USR1 200"
common_checks

CASE=hold-over-unusable-lease
setup
at 600
rm "$T/gateway_answers"
at 615
touch "$T/run/recover-hold"
probes=$(grep -cE '^(arping|ip -4 addr)' "$T/calls")
run_until 630 1515 15
check "no address or gateway probe under hold" "$(grep -cE '^(arping|ip -4 addr)' "$T/calls")" "$probes"
check "no DHCP signal under hold" "$(count '^kill -USR')" 0
check "DHCP progress kept under hold" "$(state_value renew_done)$(state_value rebind_done)$(state_value next_dhcp)" 000
rm "$T/run/recover-hold"
run_until 1530 2700 15
check "renew 60 s after the hold" "$(logged_at 'usable lease for 60 s, renewing')" 1590
check "release 180 s after the hold" "$(logged_at 'releasing and renewing')" 1710
check "renew comes first" "$(first_kill)" "kill -USR1 200"
common_checks

CASE=hold-over-reassociation-with-usable-lease
setup
at 600
scans_stuck
run_until 615 645 15
touch "$T/run/recover-hold"
at 660
associate
run_until 675 1560 15
check "reassociation renewal logged once" "$(logged 'hold: would renew the lease after reassociation')" 1
rm "$T/run/recover-hold"
run_until 1575 2475 15
check "no late renew or release" "$(count '^kill -USR')" 0
check "no late action" "$(actions)" 0
common_checks

CASE=hold-over-natural-recovery-while-associated
setup
at 600
rm "$T/gateway_answers"
at 615
touch "$T/run/recover-hold"
run_until 630 885 15
touch "$T/gateway_answers"
run_until 900 1515 15
check "no reassociation renewal logged" "$(logged 'hold: would renew the lease after reassociation')" 0
rm "$T/run/recover-hold"
run_until 1530 2430 15
check "no late renew or release" "$(count '^kill -USR')" 0
check "no late action" "$(actions)" 0
common_checks

CASE=hold-over-natural-recovery-from-disassociated
setup
at 600
scans_stuck
at 615
touch "$T/run/recover-hold"
run_until 630 1185 15
associate
run_until 1200 1485 15
check "reassociation renewal logged once" "$(logged 'hold: would renew the lease after reassociation')" 1
rm "$T/run/recover-hold"
run_until 1500 2400 15
check "no late renew or release" "$(count '^kill -USR')" 0
check "no late action" "$(actions)" 0
common_checks

CASE=hold-defers-improv-renew
setup
at 600
: > "$T/run/improv-renew"
touch "$T/run/recover-hold"
run_until 615 675 15
check "no renew under hold" "$(count '^kill -USR1') $(markers)" "0 improv-renew"
rm "$T/run/recover-hold"
run_until 690 1200 15
check "one renew once the hold ends" "$(count '^kill -USR1 200$') $(markers)" "1 "
common_checks

CASE=hold-after-a-killed-cycle
to_first_cycle
hook window "kill -9 \$PPID"
at 915 2> /dev/null
rm -f "$T/hook_window" "$T/run/act.out"
touch "$T/run/recover-hold"
at 930
check "own down undone under hold" "$(link) $(ups)" "0x1003 1"
check "nothing reassociated" "$(sed -n '/wlan0 up/,$p' "$T/calls" | grep -c '^wpa_cli reassociate$')" 0
check "the killed cycle stays counted" "$(state_value cycles)" 1
run_until 945 1500 15
check "no further cycle under hold" "$(count '^ip link set wlan0 down')" 1
common_checks

CASE=hold-defers-improv-renew-across-reassociation
setup
at 600
scans_stuck
run_until 615 645 15
: > "$T/run/improv-renew"
touch "$T/run/recover-hold"
run_until 660 705 15
check "marker kept and no signal while disassociated" "$(count '^kill -USR') $(markers)" "0 improv-renew"
associate
run_until 720 1200 15
check "marker kept and no signal while associated" "$(count '^kill -USR') $(markers)" "0 improv-renew"
check "ordinary renewal not logged under the Improv marker" "$(logged 'hold: would renew the lease after reassociation')" 0
rm "$T/run/recover-hold"
run_until 1215 1800 15
check "one renewal and the marker gone" "$(count '^kill -USR1 200$') $(markers)" "1 "
check "no release or further signal" "$(count '^kill -USR')" 1
common_checks

CASE=hold-in-the-window-then-associated-under-hold
to_first_cycle
rm "$T/gateway_answers"
touch "$T/ap_back"
hook window "touch '$T/run/recover-hold'"
at 915
rm -f "$T/hook_window"
check "link up with the route gone" "$(link) $(grep -c '^wlan0' "$T/proc/net/route")" "0x1003 0"
check "nothing reassociated" "$(sed -n '/wlan0 up/,$p' "$T/calls" | grep -c '^wpa_cli reassociate$')" 0
run_until 930 1500 15
check "no DHCP signal under hold" "$(count '^kill -USR')" 0
check "reassociation renewal logged once" "$(logged 'hold: would renew the lease after reassociation')" 1
check "DHCP progress kept under hold" "$(state_value renew_done)$(state_value rebind_done)$(state_value next_dhcp)" 000
rm "$T/run/recover-hold"
run_until 1515 1560 15
check "no signal before 60 s without the hold" "$(count '^kill -USR')" 0
run_until 1575 1710 15
check "renew 60 s after the first check without the hold" "$(logged_at 'usable lease for 60 s, renewing')" 1575
check "release 180 s after the first check without the hold" "$(logged_at 'releasing and renewing')" 1695
check "renew comes first" "$(first_kill)" "kill -USR1 200"
common_checks

CASE=hold-keeps-old-lease-timers-over-pending-improv-restore
setup
at 600
rm "$T/gateway_answers"
run_until 615 810 15
check "renewed and released before the hold" "$(count '^kill -USR1 200$') $(count '^kill -USR2 200$') $(state_value renew_done)$(state_value rebind_done) $(state_value lease_since)" "2 1 11 615"
: > "$T/run/improv-restore"
touch "$T/run/recover-hold"
run_until 825 1500 15
check "no reload and no signal under hold" "$(count '^wpa_cli reconfigure$') $(count '^kill -USR') $(markers)" "0 3 improv-restore"
check "old lease timers kept" "$(state_value renew_done)$(state_value rebind_done) $(state_value lease_since)" "11 615"
rm "$T/run/recover-hold"
run_until 1515 1530 15
check "one reload and one more renewal" "$(count '^wpa_cli reconfigure$') $(count '^kill -USR1 200$') $(markers)" "1 3 "
check "no release right after the renewal" "$(count '^kill -USR2')" 1
run_until 1545 1695 15
check "no release 165 s after the renewal" "$(count '^kill -USR2')" 1
run_until 1710 1725 15
check "release 180 s after the renewal" "$(grep 'releasing and renewing' "$T/run/recover.log" | grep -v 'hold: would' | tail -n 1 | cut -d' ' -f1)" 1710
common_checks 1

CASE=hold-at-the-gate-before-renew
setup
at 600
rm "$T/gateway_answers"
run_until 615 660 15
hold_at_gate 675
check "no DHCP signal" "$(count '^kill -USR')" 0
check "decision logged" "$(logged 'hold: would associated without a usable lease for 60 s, renewing')" 1
check "renew progress kept" "$(state_value renew_done)" 0
run_until 690 900 15
check "renew comes first" "$(first_kill)" "kill -USR1 200"
check "one release follows" "$(count '^kill -USR2 200$')" 1
common_checks

CASE=hold-at-the-gate-before-release
setup
at 600
rm "$T/gateway_answers"
run_until 615 780 15
hold_at_gate 795
check "no release" "$(count '^kill -USR2')" 0
check "release progress kept" "$(state_value rebind_done)" 0
run_until 810 900 15
check "release and renew once the hold is gone" "$(count '^kill -USR2 200$') $(count '^kill -USR1 200$')" "1 2"
common_checks

CASE=hold-at-the-gate-before-a-spaced-renew
setup
at 600
rm "$T/gateway_answers"
run_until 615 2580 15
renews=$(count '^kill -USR1')
hold_at_gate 2595
check "no signal at the gate" "$(count '^kill -USR1')" "$renews"
at 2610
check "spaced renew once the hold is gone" "$(count '^kill -USR1')" "$((renews + 1))"
common_checks

CASE=hold-at-a-due-link-cycle
to_first_cycle
mkdir -p "$T/tracebin"
cat > "$T/tracebin/cut" << EOS
#!/bin/sh
if [ -e "\$T/hook_hold_log" ] && tail -n 1 "\$T/kmsg" | grep -q 'hold: would.*cycling'; then
	mv "\$T/hook_hold_log" "\$T/hook_hold_log.fired"
	. "\$T/hook_hold_log.fired"
fi
exec $(command -v cut) "\$@"
EOS
chmod +x "$T/tracebin/cut"
touch "$T/run/recover-hold"
hook hold_log "cp '$T/run/recover.state' '$T/state_at_hold_log'; : > '$T/at_decision'; waited=0; while [ ! -e '$T/decision_ack' ] && [ \$waited -lt 100 ]; do '$REAL_SLEEP' 0.1; waited=\$((waited + 1)); done"
echo "915.42 9999.00" > "$T/proc/uptime"
kill_step_at_handshake "$T/tracebin:$WORK/bin"
rm -f "$T/run/act.out"
check "hold decision reached" "$([ -e "$T/at_decision" ] && echo yes)" yes
check "step ended by SIGKILL" "$step_rc" 137
check "no cycle saved before the decision" "$(sed -n 's/^cycles=//p' "$T/state_at_hold_log")" 0
check "interrupted step left the saved state alone" "$(cksum < "$T/run/recover.state")" "$(cksum < "$T/state_at_hold_log")"
check "no link change" "$(count '^ip link set')" 0
rm "$T/run/recover-hold"
at 930
check "first cycle counted once" "$(state_value cycles) $(count '^ip link set wlan0 down')" "1 1"
check "first cycle numbered 1" "$(logged 'cycling wlan0 down and up (1 of 12)')" 1
common_checks

CASE=dhcp-renew-fails
setup
at 600
rm "$T/gateway_answers"
fail_signal USR1
run_until 615 720 15
check "renew tried at every check from 60 s" "$(count '^kill -USR1 200$')" 4
check "failures logged" "$(logged 'usable lease for [0-9]* s, renewing: could not send USR1')" 4
check "nothing logged as sent" "$(logged ': sent')" 0
check "renew progress kept" "$(state_value renew_done)" 0
check "no release" "$(count '^kill -USR2')" 0
heal_signal USR1
at 735
check "renew sent once the signal works" "$(logged 'usable lease for 120 s, renewing: sent USR1')" 1
check "renew progress recorded" "$(state_value renew_done)" 1
run_until 750 900 15
check "release 180 s after the start" "$(logged_at 'releasing and renewing')" 795
check "one release" "$(count '^kill -USR2 200$')" 1
common_checks

CASE=dhcp-release-first-signal-fails
stale_lease_before_release
fail_signal USR2
run_until 795 825 15
check "release tried at every check" "$(count '^kill -USR2 200$')" 3
check "no renew after a refused release" "$(count '^kill -USR1 200$')" 1
check "failures logged" "$(logged 'releasing and renewing: could not send USR2')" 3
check "release progress and debt kept" "$(state_value rebind_done) $(state_value renew_owed)" "0 0"
heal_signal USR2
at 840
check "release and renew sent once" "$(logged 'releasing and renewing: sent USR2 USR1')" 1
check "release recorded" "$(state_value rebind_done) $(state_value renew_owed) $(state_value next_dhcp)" "1 0 2640"
common_checks

CASE=dhcp-renew-fails-after-release-with-usable-lease
stale_lease_before_release
fail_signal USR1
at 795
check "release sent first" "$(count '^kill -USR2 200$')" 1
check "partial send logged" "$(logged 'releasing and renewing: sent USR2, could not send USR1')" 1
check "debt recorded and release progress kept" "$(state_value renew_owed) $(state_value rebind_done)" "1 0"
lease_usable_again
heal_signal USR1
at 810
check "renew only at the next check" "$(count '^kill -USR2 200$') $(count '^kill -USR1 200$')" "1 3"
check "retry logged" "$(logged 'renewing the lease after an incomplete release and renew: sent USR1')" 1
check "debt cleared and spacing started" "$(state_value renew_owed) $(state_value rebind_done) $(state_value next_dhcp)" "0 1 2610"
run_until 825 2580 15
check "usable lease noticed" "$(logged 'lease and gateway usable again')" 1
check "no further signal" "$(count '^kill -USR')" 4
common_checks

CASE=dhcp-renew-retry-keeps-failing
stale_lease_before_release
fail_signal USR1
at 795
lease_usable_again
run_until 810 870 15
check "release not repeated" "$(count '^kill -USR2 200$')" 1
check "renew retried at every check" "$(count '^kill -USR1 200$')" 7
check "failed retries logged" "$(logged 'incomplete release and renew: could not send USR1')" 5
check "debt kept" "$(state_value renew_owed)" 1
heal_signal USR1
at 885
check "retry lands" "$(logged 'incomplete release and renew: sent USR1')" 1
check "debt cleared" "$(state_value renew_owed)" 0
run_until 900 2500 30
check "no signal after the retry" "$(count '^kill -USR')" 9
common_checks

CASE=dhcp-debt-survives-a-hold
stale_lease_before_release
fail_signal USR1
at 795
lease_usable_again
heal_signal USR1
touch "$T/run/recover-hold"
run_until 810 1000 15
check "no signal under hold" "$(count '^kill -USR')" 3
check "debt kept under hold" "$(state_value renew_owed)" 1
check "no hold decision logged" "$(logged 'hold: would')" 0
rm "$T/run/recover-hold"
at 1015
check "renew only once the hold is gone" "$(count '^kill -USR2 200$') $(count '^kill -USR1 200$')" "1 3"
check "debt cleared and release progress recorded" "$(state_value renew_owed) $(state_value rebind_done)" "0 1"
run_until 1030 2800 30
check "no signal afterwards" "$(count '^kill -USR')" 4
common_checks

CASE=dhcp-debt-and-improv-marker
stale_lease_before_release
fail_signal USR1
at 795
lease_usable_again
: > "$T/run/improv-renew"
at 810
check "marker kept while the signal fails" "$(markers)" improv-renew
check "Improv renew came first" "$(logged 'incomplete release')" 0
heal_signal USR1
at 825
check "marker used and removed" "$(markers)" ""
check "Improv renew logged" "$(logged 'requested DHCP renewal after Improv')" 1
check "debt cleared by it" "$(state_value renew_owed)" 0
check "no separate debt retry" "$(logged 'incomplete release')" 0
run_until 840 1500 30
check "no further signal" "$(count '^kill -USR2 200$') $(count '^kill -USR1 200$')" "1 4"
common_checks

CASE=dhcp-debt-cleared-by-reassociation
stale_lease_before_release
fail_signal USR1
at 795
heal_signal USR1
scans_stuck
run_until 810 840 15
lease_usable_again
associate
at 855
check "renew sent at reassociation" "$(logged 'renewing the lease after reassociation: sent USR1')" 1
check "debt cleared" "$(state_value renew_owed)" 0
check "old debt not retried" "$(logged 'incomplete release')" 0
run_until 870 1500 30
check "no signal beyond the reassociation renew" "$(count '^kill -USR')" 4
common_checks

CASE=dhcp-reassociation-renew-fails
setup
at 600
scans_stuck
run_until 615 645 15
rm "$T/gateway_answers"
fail_signal USR1
associate
run_until 660 705 15
check "renew tried at every check" "$(count '^kill -USR1 200$')" 4
check "failures logged" "$(logged 'renewing the lease after reassociation: could not send USR1')" 4
check "nothing logged as sent" "$(logged 'after reassociation: sent')" 0
check "reassociation renew still due" "$(state_value assoc) $(state_value renew_done)" "0 0"
heal_signal USR1
at 720
check "renew lands" "$(logged 'after reassociation: sent USR1')" 1
check "progress recorded" "$(state_value assoc) $(state_value renew_done)" "1 1"
run_until 735 1100 15
check "release 180 s after the renew" "$(logged_at 'releasing and renewing')" 900
common_checks

CASE=dhcp-spaced-renew-fails
setup
at 600
rm "$T/gateway_answers"
run_until 615 2580 15
renews=$(count '^kill -USR1')
check "ladder reached the spaced renew" "$(state_value next_dhcp)" 2595
fail_signal USR1
run_until 2595 2640 15
check "spaced renew retried at every check" "$(count '^kill -USR1')" "$((renews + 4))"
check "failures logged" "$(logged 'usable lease for [0-9]* s, renewing: could not send USR1')" 4
check "spacing kept" "$(state_value next_dhcp)" 2595
heal_signal USR1
at 2655
check "spaced renew lands" "$(state_value next_dhcp)" 4455
run_until 2670 2700 15
check "no repeated renew" "$(count '^kill -USR1')" "$((renews + 5))"
common_checks

CASE=dhcp-debt-ignored-while-the-watchdog-is-old
setup
printf 'ELF...healthy...' > "$T/proc/1/exe"
echo renew_owed=1 > "$T/run/recover.state"
run_until 600 900 15
check "no signal" "$(count '^kill -USR')" 0
check "debt kept" "$(state_value renew_owed)" 1
common_checks

CASE=daemon-missing
setup
at 600
rm -rf "$T/proc/200"
scans_stuck
run_until 615 5000 120
check "nothing restarted" "$(grep -cE '^(wpa_cli (scan|reassociate)$|ip link|wpa_supplicant |kill|udhcpc)' "$T/calls")" 0
check "logged once" "$(logged 'left to the watchdog')" 1
common_checks

CASE=supplicant-not-answering
setup
supervise
at 600
touch "$T/wpa/hung" "$T/wpa/recovers_on_start"
run_until 615 4500
check "no start while silent for less than 3900 s" "$(count '^wpa_supplicant ')" 0
check "no kill while silent for less than 3900 s" "$(count '^kill 100$')" 0
check "put off logged" "$(logged 'networks in memory cannot be read, put off')" 4
run_until 4530 6000
check "exactly one restart afterwards" "$(count '^wpa_supplicant ')" 1
restarted=$(logged_at 'restarted wpa_supplicant')
check_le "not before 3900 s of silence" 4515 "${restarted:-0}"
check "not offline for ever" "$(state_value cls)" associated
check "no ctrl rungs" "$(grep -cE '^(ip link|wpa_cli (scan|reassociate)$)' "$T/calls")" 0
common_checks

CASE=restart-waits-for-a-fresh-comparison
setup
at 600
touch "$T/wpa/hung"
run_until 615 1800
check "put off while everything is silent" "$(logged 'networks in memory cannot be read, put off')" 1
rm "$T/wpa/hung"
touch "$T/wpa/status_silent"
run_until 1815 2100
check "none before the next due time" "$(count '^wpa_supplicant ')" 0
at 2115
check "restart at the next due time" "$(count '^wpa_supplicant ')" 1
run_until 2130 3000
check "exactly one restart" "$(count '^wpa_supplicant ')" 1
check "class still no-answer" "$(state_value cls)" no-answer
common_checks

CASE=short-silence-late-in-a-long-outage
setup
supervise
at 600
scans_stuck
printf '2\tadded\tany\t\n' >> "$T/wpa/networks"
run_until 615 4785
check "every due restart refused while memory differs" "$(logged 'networks in memory differ')" 4
touch "$T/wpa/hung"
at 4815
check "one missed check is not a long silence" "$(count '^wpa_supplicant ') $(count '^kill 100$')" "0 0"
rm "$T/wpa/hung"
at 4845
touch "$T/wpa/hung"
run_until 4875 8745 60
check "the silence is counted from the last answer" "$(count '^wpa_supplicant ')" 0
common_checks

CASE=silent-status-with-readable-networks
setup
supervise
at 600
touch "$T/wpa/status_silent"
printf '2\tadded\tany\t\n' >> "$T/wpa/networks"
run_until 615 3915 60
check "readable networks refuse the restart" "$(logged 'networks in memory differ')" 4
touch "$T/wpa/hung"
run_until 3975 7755 60
check "a readable list ends the silence" "$(count '^wpa_supplicant ')" 0
common_checks

CASE=silence-not-observed
setup
supervise
at 600
touch "$T/wpa/hung"
run_until 615 1215
at 4815
check "time without checks is not silence" "$(count '^wpa_supplicant ')" 0
common_checks

CASE=one-restart-without-the-comparison
setup
supervise
at 600
touch "$T/wpa/hung"
hook kill 'cp "$T/run/recover.state" "$T/state_at_kill"'
run_until 615 10500 60
check "one restart in the episode" "$(count '^wpa_supplicant ') $(count '^kill ')" "1 1"
check "later attempts refused" "$(($(logged 'the one restart without the comparison is used') > 0))" 1
check "saved before the process is stopped" \
	"$(grep -E '^(next_restart|episode_restarts|boot_restarts|silent_restart)=' "$T/state_at_kill" | tr '\n' ' ')" \
	"next_restart=5715 episode_restarts=1 boot_restarts=1 silent_restart=1 "
rm "$T/wpa/hung"
at 10515
touch "$T/wpa/hung"
run_until 10530 15300 60
check "available again after an association" "$(count '^wpa_supplicant ')" 2
common_checks

CASE=restart-cannot-be-recorded
setup
at 600
scans_stuck
run_until 615 1185
mkdir "$T/run/recover.state.new"
at 1215 2> /dev/null
at 1230 2> /dev/null
check "nothing stopped or started" "$(count '^kill ') $(count '^wpa_supplicant ')" "0 0"
check "reason logged" "$(logged 'the restart cannot be recorded')" 2
rmdir "$T/run/recover.state.new"
at 1245
check "restart once the state can be saved" "$(count '^wpa_supplicant ')" 1
common_checks

CASE=silence-ended-while-the-state-cannot-be-saved
setup
supervise
at 100
touch "$T/wpa/hung"
printf '2\tadded\tany\t\n' >> "$T/wpa/networks"
run_until 115 4285
check "no restart yet" "$(count '^wpa_supplicant ') $(count '^kill ')" "0 0"
rm "$T/wpa/hung"
touch "$T/wpa/status_silent"
echo next_restart=4300 >> "$T/run/recover.state"
mkdir "$T/run/recover.state.new"
at 4300 2> /dev/null
check "the difference is seen" "$(logged 'networks in memory differ')" 1
rmdir "$T/run/recover.state.new"
touch "$T/wpa/hung"
at 4315
check "one missed check stops nothing" "$(count '^wpa_supplicant ') $(count '^kill ')" "0 0"
run_until 4345 8185
check "nothing before 3900 s of new silence" "$(count '^wpa_supplicant ') $(count '^kill ')" "0 0"
run_until 8215 9145
check "one restart after them" "$(count '^wpa_supplicant ') $(count '^kill ')" "1 1"
common_checks

for fixed in recover.silence recover.s; do
	CASE=silence-ended-while-$fixed-cannot-be-changed
	setup
	supervise
	for cmd in rm mv; do
		printf '#!/bin/sh\n[ -e "$T/fixed" ] && case "$*" in *%s*) exit 1 ;; esac\nexec %s "$@"\n' "$fixed" "$(command -v $cmd)" > "$T/bin/$cmd"
		chmod +x "$T/bin/$cmd"
	done
	at 100 2> /dev/null
	touch "$T/wpa/hung"
	run_until 115 4285
	check "nothing stopped yet" "$(count '^wpa_supplicant ') $(count '^kill ')" "0 0"
	rm "$T/wpa/hung"
	echo SCANNING > "$T/wpa/state"
	touch "$T/fixed"
	find "$T/run" -name "$fixed*" -exec chmod a-w {} +
	[ "$fixed" = recover.silence ] || mkdir "$T/run/recover.state.new"
	at 4300
	check "the answer is seen" "$(logged 'state no-association')" 1
	rm "$T/fixed"
	find "$T/run" -name "$fixed*" -exec chmod u+w {} +
	[ "$fixed" = recover.silence ] || rmdir "$T/run/recover.state.new"
	touch "$T/wpa/hung"
	at 4315
	check "one missed check stops nothing" "$(count '^wpa_supplicant ') $(count '^kill ')" "0 0"
	run_until 4345 8785
	check "nothing before the next due time after 3900 s of new silence" "$(count '^wpa_supplicant ') $(count '^kill ')" "0 0"
	at 8815
	check "one restart then" "$(count '^wpa_supplicant ') $(count '^kill ')" "1 1"
	common_checks
done

CASE=supervisor-restarted-during-a-silence
setup
supervise
at 100
touch "$T/wpa/hung"
run_until 115 4285
stop_supervisor
run_until 4315 8185
check "the silence starts again" "$(count '^wpa_supplicant ') $(count '^kill ')" "0 0"
run_until 8215 9145
check "one restart after 3900 s with the new supervisor" "$(count '^wpa_supplicant ') $(count '^kill ')" "1 1"
common_checks

CASE=single-step-beside-the-supervisor
setup
supervise
at 100
touch "$T/wpa/hung"
run_until 115 4270
check "nothing stopped yet" "$(count '^wpa_supplicant ') $(count '^kill ')" "0 0"
rm "$T/wpa/hung"
echo SCANNING > "$T/wpa/state"
before=$(seen_by_step)
step_beside 4285
check "the step is refused" "$step_rc" 1
check "the step says why" "$(grep -c '^The supervisor .* is running; nothing was checked or changed$' "$T/said")" 1
check "the step asks nothing and changes nothing" "$(seen_by_step)" "$before"
at 4300
check "the supervisor gets the answer itself" "$(logged 'state no-association')" 1
touch "$T/wpa/hung"
run_until 4315 8185
check "nothing before 3900 s of new silence" "$(count '^wpa_supplicant ') $(count '^kill ')" "0 0"
run_until 8215 9145
check "one restart after them" "$(count '^wpa_supplicant ') $(count '^kill ')" "1 1"
common_checks

CASE=single-steps-during-a-silence
setup
supervise
at 100
touch "$T/wpa/hung"
for part in 0 1 2; do
	run_until $((115 + part * 3000)) $((3055 + part * 3000)) 60
	step_beside $((3085 + part * 3000))
	check "step $part is refused" "$step_rc" 1
	[ "$part" = 0 ] && check "nothing stopped before 3900 s" "$(count '^wpa_supplicant ') $(count '^kill ')" "0 0"
done
check "one restart in spite of the steps" "$(count '^wpa_supplicant ') $(count '^kill ')" "1 1"
check_le "at the first due time after 3900 s" "$(logged_at 'restarted wpa_supplicant')" 4915
common_checks

for unusable in recover.run recover.single; do
	CASE=supervisor-with-unusable-$unusable
	setup
	supervise
	: > "$T/run/$unusable"
	chmod 000 "$T/run/$unusable"
	at 100 2> /dev/null
	check "the supervisor checks" "$(cut -d' ' -f2 "$T/run/recover.beat")" 100
	touch "$T/wpa/hung"
	run_until 115 9115 60
	check "one restart" "$(count '^wpa_supplicant ') $(count '^kill ')" "1 1"
	before=$(seen_by_step)
	step_beside 9130
	check "a step does not run beside it" "$((step_rc != 0)) $(seen_by_step)" "1 $before"
	check "the step says why" "$(($(wc -c < "$T/said") > 0))" 1
	chmod 600 "$T/run/$unusable"
	at 9145
	check "the supervisor holds the lock once it can" "$(lock_state)" held
	common_checks
done

CASE=children-hold-no-lock
setup
supervise
for program in start down; do
	hook $program "'$REAL_SLEEP' 300 > /dev/null 2>&1 & echo \$! >> '$T/children'"
done
echo '. "$T/../link_down"' >> "$T/hook_down"
at 600
scans_stuck
run_until 615 1500
leftovers=$(cat "$T/children")
check "wpa_supplicant and ip left processes behind" "$(count '^wpa_supplicant ') $(($(count '^ip link set wlan0 down') > 0))" "1 1"
check "the supervisor holds the lock" "$(lock_state) $(lock_files_of "$(supervisor_pid)")" "held 1"
for child in $leftovers; do
	check "a process left behind runs without the locks" "$(kill -0 "$child" && lock_files_of "$child")" 0
done
first_pid=$(supervisor_pid)
kill_supervisor
check "the lock is free at once" "$(lock_state)" free
release_orphaned_sleep
at 1515
check "a new supervisor checks at once" "$(cut -d' ' -f2 "$T/run/recover.beat") $([ "$(supervisor_pid)" != "$first_pid" ] && echo new)" "1515 new"
check "it holds the lock" "$(lock_state) $(lock_files_of "$(supervisor_pid)")" "held 1"
for child in $leftovers; do kill "$child"; done
common_checks

CASE=supervisor-started-while-the-lock-is-held
setup
supervise
exec 8>> "$T/run/recover.run"
flock -n 8
at 100
touch "$T/wpa/hung"
run_until 115 6115 60
check "it checks and restarts without the lock" "$(cut -d' ' -f2 "$T/run/recover.beat") $(count '^wpa_supplicant ')" "6115 1"
check "it does not hold the lock" "$(flock -u 8; lock_state)" free
at 6130
check "it takes the lock once that is free" "$(lock_state)" held
exec 8>&-
common_checks

CASE=single-step-without-the-supervisor
setup
exec 8>> "$T/run/recover.run"
flock -n 8
step_beside 100
check "refused beside another single step" "$step_rc $(cat "$T/calls" | wc -l | tr -d ' ')" "1 0"
flock -u 8
exec 8>&-
step_beside 115
check "it runs alone" "$step_rc $(($(count '^wpa_cli') > 0)) $(wc -c < "$T/said" | tr -d ' ')" "0 1 0"
check "it leaves the lock free" "$(lock_state)" free
common_checks

CASE=single-steps-know-no-silence
setup
at 100
touch "$T/wpa/hung"
run_until 115 6000 60
check "no restart without the comparison" "$(count '^wpa_supplicant ') $(count '^kill ')" "0 0"
common_checks

CASE=half-written-state
setup
at 600
scans_stuck
run_until 615 1185
good=$SCRIPT
SCRIPT=$T/faulty
{
	head -n 1 "$good"
	printf 'echo() {\n\tcase "$1" in boot_restarts=*) [ ! -e "$T/echo_fails" ] || return 1 ;; esac\n\tcommand echo "$@"\n}\n'
	tail -n +2 "$good"
} > "$SCRIPT"
touch "$T/echo_fails"
state_sum=$(cksum < "$T/run/recover.state")
at 1215
check "nothing stopped or started" "$(count '^kill ') $(count '^wpa_supplicant ')" "0 0"
check "reason logged" "$(logged 'the restart cannot be recorded')" 1
check "the last complete state stays" "$(cksum < "$T/run/recover.state")" "$state_sum"
rm "$T/echo_fails"
at 1245
check "restart once every line can be written" "$(count '^wpa_supplicant ')" 1
SCRIPT=$good
common_checks

for used in 0 1; do
	CASE=state-from-before-the-exception-$used
	setup
	supervise
	at 600
	touch "$T/wpa/hung"
	at 615
	sed -i -e '/^silent_/d' -e "s/^episode_restarts=.*/episode_restarts=$used/" "$T/run/recover.state"
	check "the old state has no flag" "$(grep -c '^silent_' "$T/run/recover.state")" 0
	run_until 645 8800
	check "restarts without the comparison" "$(count '^wpa_supplicant ')" $((1 - used))
	check "refused as used" "$(($(logged 'the one restart without the comparison is used') > 0))" "$used"
	common_checks
done

for order in same swapped; do
	CASE=duplicate-ssid-$order-order
	setup
	at 600
	scans_stuck
	printf 'network={\n\tssid="%s"\n\tpsk="first-example"\n}\nnetwork={\n\tssid="%s"\n\tpsk="second-example"\n\tdisabled=1\n}\n' \
		"$SSID" "$SSID" > "$T/run/wpa_supplicant.conf"
	cfg_sum=$(cksum < "$T/run/wpa_supplicant.conf")
	if [ "$order" = same ]; then
		printf '0\t%s\tany\t\n1\t%s\tany\t[DISABLED]\n' "$SSID" "$SSID" > "$T/wpa/networks"
	else
		printf '0\t%s\tany\t[DISABLED]\n1\t%s\tany\t\n' "$SSID" "$SSID" > "$T/wpa/networks"
	fi
	run_until 615 1245
	if [ "$order" = same ]; then
		check "restart when each network matches" "$(count '^wpa_supplicant ')" 1
	else
		check "no restart when another one is disabled" "$(count '^wpa_supplicant ')" 0
		check "difference logged" "$(logged 'networks in memory differ')" 1
	fi
	common_checks
done

CASE=really-hanging-commands
setup
at 600
CALL_SECONDS=2
touch "$T/wpa/hang_forever"
echo "615.42 9999.00" > "$T/proc/uptime"
started=$(date +%s)
run_step "$WORK/realbin"
elapsed=$(($(date +%s) - started))
check_le "seconds for a step with a hanging wpa_cli" "$elapsed" 6
check "timeout logged" "$(logged 'timeout after 2 s: wpa_cli')" 1
check "class no-answer" "$(logged 'state no-answer')" 1
rm "$T/wpa/hang_forever"
echo "630.42 9999.00" > "$T/proc/uptime"
run_step "$WORK/realbin"
touch "$T/ip_hang"
echo "645.42 9999.00" > "$T/proc/uptime"
started=$(date +%s)
run_step "$WORK/realbin"
elapsed=$(($(date +%s) - started))
check_le "seconds for a step with a hanging ip" "$elapsed" 6
check "ip timeout logged" "$(logged 'timeout after 2 s: ip')" 1
CALL_SECONDS=10
common_checks

CASE=boot-cap
setup
at 600
s=615
for _ in 1 2 3 4; do
	scans_stuck
	run_until "$s" $((s + 3000)) 60
	s=$((s + 3015))
	associate
	at "$s"
	s=$((s + 15))
done
check "at most six restarts per boot" "$(count '^wpa_supplicant ')" 6
common_checks

LATE='echo $PPID > "$T/runner"; kill -STOP $PPID; exec '$REAL_SLEEP' 60'

for failures in 1 2; do
	CASE=link-up-fails-$failures
	to_first_cycle
	hook up "[ \$n -le $failures ] && exit 1; . \"\$T/../link_up\""
	at 915
	check "link is up again" "$(link)" 0x1003
	check "up attempts" "$(ups)" $((failures + 1))
	check "pause between attempts" "$(count '^sleep 1$')" "$failures"
	check "failed attempts logged" "$(logged 'link up attempt . of 3 failed (exit 1)')" "$failures"
	check "success logged" "$(logged "link up on attempt $((failures + 1))")" 1
	check "reassociated" "$(sed -n '/wlan0 up/,$p' "$T/calls" | grep -c '^wpa_cli reassociate$')" 1
	run_until 930 1200
	check "no class stopped" "$(logged 'state stopped')" 0
	common_checks
done

CASE=link-up-fails-beyond-the-cycle
to_first_cycle
hook up '[ $n -le 5 ] && exit 1; . "$T/../link_up"'
at 915
check "three attempts in the cycle" "$(ups)" 3
check "link still down" "$(link)" 0x1002
at 930
check "one attempt per later check" "$(ups)" 4
run_until 945 1200 15
check "link is up again" "$(link)" 0x1003
check "no attempt after success" "$(ups)" 6
common_checks

CASE=link-up-never-works
to_first_cycle
hook up 'exit 1'
run_until 915 2400 15
check "attempts stay bounded" "$(ups)" 10
check "one link down" "$(count '^ip link set wlan0 down')" 1
check "end logged" "$(logged 'link restore ended after 120 s; wlan0 is down, left to the watchdog')" 1
check "then treated as stopped" "$(tail -n 1 "$T/run/recover.log" | grep -c 'state stopped (wpa_state INTERFACE_DISABLED')" 1
common_checks

CASE=link-up-reports-failure-but-works
to_first_cycle
hook up '. "$T/../link_up"; exit 1'
at 915
check "the effect counts" "$(link) $(ups)" "0x1003 1"
common_checks

CASE=link-taken-down-after-our-up
to_first_cycle
hook up '. "$T/../link_up"; . "$T/../link_down"'
run_until 915 1500 15
check "never raised again" "$(link) $(ups)" "0x1002 1"
check "logged" "$(logged 'changed by someone else, left alone')" 1
common_checks

CASE=link-already-down-before-the-cycle
to_first_cycle
echo 0x1002 > "$T/sys/wlan0/flags"
run_until 915 1500
check "not touched" "$(link) $(count '^ip link')" "0x1002 0"
check "logged" "$(logged 'wlan0 is down before the cycle; left alone')" 2
common_checks

CASE=link-down-refused
to_first_cycle
hook down 'exit 1'
at 915
check "no up" "$(link) $(ups)" "0x1003 0"
check "logged" "$(logged 'link down failed (exit 1); wlan0 is up, left alone')" 1
common_checks

CASE=link-down-refused-while-someone-else-takes-it-down
to_first_cycle
hook down '. "$T/../link_down"; exit 1'
run_until 915 1500 15
check "left down" "$(link) $(ups)" "0x1002 0"
common_checks

CASE=link-down-killed-after-its-effect
to_first_cycle
hook down '. "$T/../link_down"; kill -9 $$'
at 915
check "restored" "$(link) $(ups)" "0x1003 1"
common_checks

CALL_SECONDS=2

CASE=link-down-times-out-after-its-effect
to_first_cycle
hook down '. "$T/../link_down"; exec '"$REAL_SLEEP"' 60'
at 915
check "restored" "$(link) $(ups)" "0x1003 1"
check "timeout logged" "$(logged 'timeout after 2 s: ip link set')" 1
check "effect logged" "$(logged 'link down took effect despite exit 124')" 1
common_checks

CASE=link-down-times-out-without-effect
to_first_cycle
hook down 'exec '"$REAL_SLEEP"' 60'
at 915
check "no up" "$(link) $(ups)" "0x1003 0"
someone_takes_link_down
run_until 930 990 15
check "a later external down is respected" "$(link) $(ups)" "0x1002 0"
common_checks

CASE=link-down-takes-effect-late
to_first_cycle
hook down "$LATE"
at 915
check "still up and watched" "$(link) $(ups) $(logged 'watched for a late effect')" "0x1003 0 1"
run_until 930 1260 15
check "no second cycle meanwhile" "$(count '^ip link set wlan0 down') $(logged 'earlier link down is unfinished')" "1 1"
someone_takes_link_down
runner_reports
at 1275
check "restored after the late down" "$(link) $(ups)" "0x1003 1"
check "logged" "$(logged 'the link down took effect late')" 1
common_checks

CASE=link-down-never-lands-after-timeout
to_first_cycle
hook down "$LATE"
at 915
runner_reports
at 930
check "ownership dropped" "$(logged 'no late effect of the link down')" 1
someone_takes_link_down
run_until 945 1200 15
check "a later external down is respected" "$(link) $(ups)" "0x1002 0"
common_checks

CASE=link-up-times-out
to_first_cycle
hook up '[ $n -gt 1 ] || exec '"$REAL_SLEEP"' 60; . "$T/../link_up"'
at 915
check "second attempt restores" "$(link) $(ups)" "0x1003 2"
check "timeout logged" "$(logged 'link up attempt 1 of 3 failed (exit 124)')" 1
common_checks

CASE=link-up-stuck-in-the-kernel
to_first_cycle
hook up "[ \$n -gt 1 ] || { $LATE; }; . \"\$T/../link_up\""
at 915
check "no calls piled up behind a stuck one" "$(link) $(ups)" "0x1002 1"
at 930
check "restored at the next check" "$(link) $(ups)" "0x1003 2"
common_checks

CALL_SECONDS=10

CASE=terminated-in-the-window
to_first_cycle
hook window 'kill -TERM $PPID'
at 915
check "exit status" "$?" 143
check "restored before stopping" "$(link) $(ups) $(logged 'link restored; stopping')" "0x1003 1 1"
check "nothing else sent" "$(sed -n '/wlan0 up/,$p' "$T/calls" | grep -c '^wpa_cli')" 0
common_checks

CASE=killed-in-the-window
to_first_cycle
hook window 'kill -9 $PPID'
at 915 2> /dev/null
check "link left down by the kill" "$(link) $(ups)" "0x1002 0"
rm -f "$T/hook_window" "$T/run/act.out"
at 930
check "the next instance restores it" "$(link) $(ups)" "0x1003 1"
check "and reassociates" "$(sed -n '/wlan0 up/,$p' "$T/calls" | grep -c '^wpa_cli reassociate$')" 1
check "the killed cycle is counted" "$(grep -c '^cycles=1$' "$T/run/recover.state")" 1
run_until 945 1200 15
check "spacing to the next cycle kept" "$(count '^ip link set wlan0 down')" 1
at 1215
at 1230
check "next cycle after the due restart" "$(count '^ip link set wlan0 down')" 2
common_checks

CASE=two-instances
to_first_cycle
someone_takes_link_down
mkdir -p "$T/proc/500"
printf '/bin/sh\000/usr/sbin/opendot-wifi-recover\000run\000' > "$T/proc/500/cmdline"
echo "500 3 915 -" > "$T/run/link-restore"
at 930
check "left to the living owner" "$(link) $(ups)" "0x1002 0"
rm -rf "$T/proc/500"
at 945
check "taken over from a dead owner" "$(link) $(ups)" "0x1003 1"
common_checks

CASE=stale-or-broken-link-record
for record in "500 3 100 -" "500 4 910 -" "500 3" "x 3 910 -" ""; do
	to_first_cycle
	someone_takes_link_down
	echo "$record" > "$T/run/link-restore"
	at 915
	at 930
	check "left down with record '$record'" "$(link) $(ups)" "0x1002 0"
	check "record '$record' removed" "$(find "$T/run" -name 'link-restore*')" ""
	common_checks
done

CASE=interface-replaced-in-the-window
to_first_cycle
hook window 'echo 4 > "$T/sys/wlan0/ifindex"'
run_until 915 1170 15
check "the new interface is not raised" "$(link) $(ups)" "0x1002 0"
check "logged" "$(logged 'wlan0 is replaced or gone; left alone')" 1
common_checks

CASE=raised-by-someone-else-in-the-window
to_first_cycle
hook window '. "$T/../link_up"'
at 915
check "no second up" "$(link) $(ups)" "0x1003 0"
common_checks

CASE=s41wifi-starts-in-the-window
to_first_cycle
mkdir -p "$T/proc/400"
printf '/bin/sh\000/etc/init.d/S41wifi\000start\000' > "$T/proc/400/cmdline"
hook window 'echo 400 > "$T/run/connect.pid"'
run_until 915 1170 15
check "left to S41wifi" "$(ups) $(logged 'the link is left to it')" "0 1"
common_checks

CASE=supplicant-stopped-in-the-window
to_first_cycle
hook window 'rm -rf "$T/proc/100"'
run_until 915 1170 15
check "left down" "$(link) $(ups)" "0x1002 0"
common_checks

CASE=hold-in-the-window
to_first_cycle
hook window 'touch "$T/run/recover-hold"'
at 915
check "own down is undone" "$(link) $(ups)" "0x1003 1"
check "nothing else sent" "$(sed -n '/wlan0 up/,$p' "$T/calls" | grep -c '^wpa_cli reassociate$')" 0
check "logged" "$(logged 'hold: not reassociating')" 1
common_checks

CASE=networks-disabled-in-the-window
to_first_cycle
hook window "printf '1\\t%s\\tany\\t[DISABLED]\\n' $SSID > \"\$T/wpa/networks\""
run_until 915 1500
check "own down is undone" "$(link) $(ups)" "0x1003 1"
check "disabled networks are respected" "$(sed -n '/wlan0 up/,$p' "$T/calls" | grep -cE '^wpa_cli (reassociate|scan)$')" 0
common_checks

CASE=lock-held-by-another
to_first_cycle
exec 8>> "$T/run/recover.lock"
flock -n 8
calls_sum=$(cksum < "$T/calls")
state_sum=$(cksum < "$T/run/recover.state")
log_sum=$(cksum < "$T/run/recover.log")
at 915
check "exit status while locked" "$?" 0
check "no probes or actions while locked" "$(cksum < "$T/calls")" "$calls_sum"
check "state unchanged while locked" "$(cksum < "$T/run/recover.state")" "$state_sum"
check "log unchanged while locked" "$(cksum < "$T/run/recover.log")" "$log_sum"
flock -u 8
exec 8>&-
at 915
check "the due cycle runs after release" "$(count '^ip link set wlan0 down') $(link) $(ups)" "1 0x1003 1"
check "the cycle is counted after release" "$(grep -c '^cycles=1$' "$T/run/recover.state")" 1
common_checks

CASE=lock-held-across-the-cycle
to_first_cycle
probe='if flock -n 8 8>> "$T/run/recover.lock"; then echo free; else echo held; fi >> "$T/lock_probe"'
hook down "$probe; . \"\$T/../link_down\""
hook up "$probe; . \"\$T/../link_up\""
at 915
check "lock held during link down and up" "$(cat "$T/lock_probe")" "held
held"
check "cycle completed" "$(link) $(ups)" "0x1003 1"
check "lock released after the step" "$(if flock -n 8 8>> "$T/run/recover.lock"; then echo free; else echo held; fi)" free
common_checks

for blocker in lock hold watchdog; do
	CASE=improv-restore-blocked-by-$blocker
	setup
	case $blocker in
	lock)
		exec 8>> "$T/run/recover.lock"
		flock -n 8
		;;
	hold) touch "$T/run/recover-hold" ;;
	watchdog) printf 'ELF...healthy...' > "$T/proc/1/exe" ;;
	esac
	at 600
	: > "$T/run/improv-restore"
	run_until 615 675 15
	check "no reconfigure or renew" "$(count '^wpa_cli reconfigure$') $(count '^kill -USR1')" "0 0"
	check "restore marker retained" "$(markers)" improv-restore
	case $blocker in
	lock)
		flock -u 8
		exec 8>&-
		;;
	hold) rm "$T/run/recover-hold" ;;
	esac
	if [ "$blocker" = watchdog ]; then
		common_checks
	else
		at 690
		check "reconfigure once the block ends" "$(count '^wpa_cli reconfigure$') $(markers)" "1 improv-renew"
		common_checks 1
	fi
done

CASE=improv-restore-reconfigure-fails-then-renews
setup
at 600
: > "$T/run/improv-restore"
echo FAIL > "$T/wpa/reconfigure_reply"
at 615
check "failed reconfigure keeps the restore marker" "$(count '^wpa_cli reconfigure$') $(markers)" "1 improv-restore"
check "no renew after a failed reconfigure" "$(count '^kill -USR1')" 0
rm "$T/wpa/reconfigure_reply"
at 630
check "retried reconfigure moves the marker" "$(count '^wpa_cli reconfigure$') $(markers)" "2 improv-renew"
check "the reconfigure step ends without a renew" "$(count '^kill -USR1')" 0
at 645
check "renew on the next associated step despite a healthy lease" "$(count '^kill -USR1 200$')" 1
check "renew marker removed" "$(markers)" ""
run_until 660 1200 15
check "no repeated renew on healthy steps" "$(count '^kill -USR1')" 1
check "no repeated reconfigure" "$(count '^wpa_cli reconfigure$')" 2
common_checks 2

CASE=improv-restore-while-supplicant-is-unresponsive
setup
at 600
: > "$T/run/improv-restore"
touch "$T/wpa/hung"
at 615
at 1214
check "no premature restart during restore" "$(count '^wpa_supplicant ')" 0
at 1215
check "restart still works after 600 seconds" "$(count '^wpa_supplicant ')" 1
check "restore remains pending" "$(markers)" improv-restore
rm "$T/wpa/hung"
at 1230
check "reload after restart" "$(markers)" improv-renew
common_checks 4

CASE=first-improv-interrupted-while-supplicant-is-unresponsive
setup
printf 'ctrl_interface=DIR=/run/wpa_supplicant\nupdate_config=0\n' > "$T/run/wpa_supplicant.conf"
cfg_sum=$(cksum < "$T/run/wpa_supplicant.conf")
: > "$T/wpa/networks"
echo INACTIVE > "$T/wpa/state"
at 600
: > "$T/run/improv-restore"
touch "$T/wpa/hung" "$T/wpa/recovers_on_start"
run_until 615 1200 15
check "no restart before 600 seconds" "$(count '^wpa_supplicant ')" 0
at 1215
check "restart with a configuration without networks" "$(count '^wpa_supplicant ') $(markers)" "1 improv-restore"
at 1230
check "reload after the restart" "$(markers)" improv-renew
common_checks "$(count '^wpa_cli reconfigure$')"

CASE=improv-restore-without-a-configuration
setup
at 600
rm "$T/run/wpa_supplicant.conf"
: > "$T/run/improv-restore"
touch "$T/wpa/hung"
run_until 615 1245 15
check "no restart without a configuration" "$(count '^wpa_supplicant ') $(count '^kill ')" "0 0"
check "reason logged" "$(logged 'no runtime configuration')" 1
check "restore remains pending" "$(markers)" improv-restore

CASE=improv-renew-waits-for-association
setup
at 600
echo DISCONNECTED > "$T/wpa/state"
route_down
rm "$T/ipv4"
: > "$T/run/improv-renew"
run_until 615 900 15
check "no renew while disconnected" "$(count '^kill -USR1')" 0
check "renew marker retained while disconnected" "$(markers)" improv-renew
associate
at 915
check "renew once associated" "$(count '^kill -USR1 200$')" 1
check "renew marker removed once associated" "$(markers)" ""
renews=$(count '^kill -USR1')
run_until 930 1500 15
check "no repeated renew on healthy steps" "$(count '^kill -USR1')" "$renews"
common_checks

CASE=improv-publish-fails-then-restores
setup
at 600
: > "$T/run/improv-publish"
touch "$T/publish_fails"
at 615
check "agent asked to publish" "$(count '^opendot-agent recover-wifi$')" 1
check "no reconfigure or DHCP after a failed publish" "$(count '^wpa_cli reconfigure$') $(count '^kill -USR')" "0 0"
check "publish marker retained" "$(markers)" improv-publish
rm "$T/publish_fails"
at 630
check "agent retried on the next step" "$(count '^opendot-agent recover-wifi$')" 2
check "reconfigure in the same step as the publish" "$(count '^wpa_cli reconfigure$') $(markers)" "1 improv-renew"
check "the publish step ends without a renew" "$(count '^kill -USR1')" 0
at 645
check "renew after the publish" "$(count '^kill -USR1 200$') $(markers)" "1 "
run_until 660 1200 15
check "exactly one renew" "$(count '^kill -USR1')" 1
check "no repeated publish" "$(count '^opendot-agent recover-wifi$')" 2
check "no repeated reconfigure" "$(count '^wpa_cli reconfigure$')" 1
common_checks 1

CASE=improv-publish-then-reconfigure-fails
setup
at 600
: > "$T/run/improv-publish"
echo FAIL > "$T/wpa/reconfigure_reply"
at 615
check "agent asked to publish" "$(count '^opendot-agent recover-wifi$')" 1
check "failed reconfigure leaves only the restore marker" "$(count '^wpa_cli reconfigure$') $(markers)" "1 improv-restore"
check "no renew after a failed reconfigure" "$(count '^kill -USR1')" 0
rm "$T/wpa/reconfigure_reply"
at 630
check "agent not asked again" "$(count '^opendot-agent recover-wifi$')" 1
check "retried reconfigure moves the marker" "$(count '^wpa_cli reconfigure$') $(markers)" "2 improv-renew"
at 645
check "renew after the retried reconfigure" "$(count '^kill -USR1 200$') $(markers)" "1 "
run_until 660 1200 15
check "exactly one renew" "$(count '^kill -USR1')" 1
check "no repeated publish" "$(count '^opendot-agent recover-wifi$')" 1
common_checks 2

for blocker in lock hold watchdog conflict symlink; do
	CASE=improv-publish-blocked-by-$blocker
	setup
	case $blocker in
	lock)
		exec 8>> "$T/run/recover.lock"
		flock -n 8
		;;
	hold) touch "$T/run/recover-hold" ;;
	watchdog) printf 'ELF...healthy...' > "$T/proc/1/exe" ;;
	esac
	at 600
	case $blocker in
	conflict)
		: > "$T/run/improv-restore"
		: > "$T/run/improv-publish"
		expected="improv-publish improv-restore"
		;;
	symlink)
		: > "$T/publish-target"
		ln -s "$T/publish-target" "$T/run/improv-publish"
		expected=""
		;;
	*)
		: > "$T/run/improv-publish"
		expected=improv-publish
		;;
	esac
	run_until 615 675 15
	check "no publish, reconfigure or renew" "$(count '^opendot-agent') $(count '^wpa_cli reconfigure$') $(count '^kill -USR1')" "0 0 0"
	check "markers unchanged" "$(markers)" "$expected"
	if [ "$blocker" = symlink ]; then
		check "symlink left in place" "$([ -L "$T/run/improv-publish" ] && echo link)" link
		check "symlink target untouched" "$(wc -c < "$T/publish-target" | tr -d ' ')" 0
	fi
	case $blocker in
	lock)
		flock -u 8
		exec 8>&-
		;;
	hold) rm "$T/run/recover-hold" ;;
	esac
	case $blocker in
	lock | hold)
		at 690
		check "publish and reconfigure once the block ends" "$(count '^opendot-agent recover-wifi$') $(count '^wpa_cli reconfigure$') $(markers)" "1 1 improv-renew"
		common_checks 1
		;;
	*) common_checks ;;
	esac
done

CASE=heartbeat
setup
mkdir -p "$T/beatbin"
cat > "$T/beatbin/sleep" << 'EOS'
#!/bin/sh
[ "$1" = 15 ] || exit 0
echo "$PPID" > "$T/loop"
cat "$T/run/recover.beat" >> "$T/beats" 2> /dev/null || echo none >> "$T/beats"
n=$(wc -l < "$T/beats")
echo "$((900 + n * 15)).42 9999.00" > "$T/proc/uptime"
[ "$n" -lt 3 ] || kill "$PPID"
EOS
cat > "$T/beatbin/arping" << 'EOS'
#!/bin/sh
cat "$T/run/recover.beat" >> "$T/during" 2> /dev/null || echo none >> "$T/during"
EOS
chmod +x "$T/beatbin/sleep" "$T/beatbin/arping"
echo "900.42 9999.00" > "$T/proc/uptime"
PATH="$T/beatbin:$WORK/bin:$PATH" OPENDOT_WIFI_RUN="$T/run" OPENDOT_WIFI_CTRL="$T/ctrl" OPENDOT_PROC="$T/proc" \
	OPENDOT_SYSNET="$T/sys" OPENDOT_KMSG="$T/kmsg" OPENDOT_KILL="$WORK/bin/fakekill" $SHELL_UNDER_TEST "$SCRIPT" run 2> /dev/null
loop=$(cat "$T/loop")
check "one beat after each completed step" "$(cat "$T/beats")" "$loop 900
$loop 915
$loop 930"
check "no beat before a step is complete" "$(uniq "$T/during")" "none
$loop 900
$loop 915"
check "the beat appears whole" "$(if [ -e "$T/run/recover.beat.new" ]; then echo partial; else echo whole; fi)" whole
rm "$T/run/recover.beat"
at 1000
check "a single step makes no beat" "$([ -e "$T/run/recover.beat" ] && echo beat)" ""

CASE=diag-redacted
setup
disassociate_no_scan
mkdir -p "$T/proc/sys/kernel/random"
echo 00000000-0000-0000-0000-000000000000 > "$T/proc/sys/kernel/random/boot_id"
printf 'wlan0: CTRL-EVENT-CONNECTED - Connection to 00:11:22:33:44:55 completed\nwlan0: Trying to associate with SSID '"'"'%s'"'"'\n' "$SSID" > "$T/run/wpa_supplicant.log"
echo "Lease of 192.0.2.10 obtained" > "$T/run/udhcpc.log"
echo 1700 > "$T/proc/uptime"
out=$(PATH="$WORK/bin:$PATH" OPENDOT_WIFI_RUN="$T/run" OPENDOT_WIFI_CTRL="$T/ctrl" OPENDOT_PROC="$T/proc" \
	OPENDOT_SYSNET="$T/sys" OPENDOT_KMSG="$T/kmsg" $SHELL_UNDER_TEST "$SCRIPT" diag)
check "diag has no SSID" "$(echo "$out" | grep -c -e "$SSID" -e "$OTHER")" 0
check "diag has no MAC" "$(echo "$out" | grep -cE '([0-9a-f]{2}:){5}')" 0
check "diag has no IPv4" "$(echo "$out" | grep -c '192\.0\.2\.')" 0
check "diag reports state" "$(echo "$out" | grep -c '^wpa_state=SCANNING$')" 1
check "diag reports scan count" "$(echo "$out" | grep -c '^scan results: 0$')" 1
check "diag reports network flags" "$(echo "$out" | grep -c '^network 1 flags none$')" 1
check "diag reports the watchdog" "$(echo "$out" | grep -c '^watchdog PR #22 marker present$')" 1
check "diag compares memory and file" "$(echo "$out" | grep -c '^networks in memory match the runtime file$')" 1
check "diag changes nothing" "$(actions)" 0

CASE=hex-ssid
setup
echo 1700 > "$T/proc/uptime"
printf 'network={\nssid=6c6162225cc3a9\n}\n' > "$T/run/wpa_supplicant.conf"
hex_compare() {
	printf '0\t%s\tany\t[CURRENT]\n' "$1" > "$T/wpa/networks"
	PATH="$WORK/bin:$PATH" OPENDOT_WIFI_RUN="$T/run" OPENDOT_WIFI_CTRL="$T/ctrl" OPENDOT_PROC="$T/proc" \
		OPENDOT_SYSNET="$T/sys" OPENDOT_KMSG="$T/kmsg" $SHELL_UNDER_TEST "$SCRIPT" diag |
		grep -c '^networks in memory match the runtime file$'
}
check "hex profile with escaped characters matches" "$(hex_compare 'lab\"\\\xc3\xa9')" 1
check "another SSID with the same profile count refuses restart" "$(hex_compare other)" 0
printf 'network={\nssid=616\n}\n' > "$T/run/wpa_supplicant.conf"
check "odd hex length refuses restart" "$(hex_compare a)" 0
printf 'network={\nssid=616263\n' > "$T/run/wpa_supplicant.conf"
check "unclosed block refuses restart" "$(hex_compare abc)" 0

echo "$TESTS checks, $FAILS failed ($SHELL_UNDER_TEST)"
[ "$FAILS" = 0 ]
