#!/bin/sh
set -u

SHELL_UNDER_TEST=${SHELL_UNDER_TEST:-sh}
PARTS=$(sed -n 's/^if part \([1-9][0-9]*\); then$/\1/p' "$0" | sort -nu | tr '\n' ' ')
PART=
SUM=

usage() {
	echo "usage: $0 [--part N], N is one of: $PARTS" >&2
	exit 2
}

run_parts() {
	export SHELL_UNDER_TEST
	exec python3 -IB "$(dirname "$0")/run-wifi-recover-parts.py" "$0" "$@"
}

case "$#:${1:-}" in
0:) run_parts $PARTS ;;
2:--part)
	case "$2" in '' | *[!0-9]*) usage ;; esac
	case " $PARTS" in *" $2 "*) run_parts "$2" ;; *) usage ;; esac
	;;
3:--run-part) PART=$2 SUM=$3 ;;
*) usage ;;
esac

ROOT=$(cd "$(dirname "$0")/.." && pwd)
SCRIPT=$ROOT/buildroot/board/cannoli/rootfs-overlay/usr/sbin/opendot-wifi-recover
SSID=TestNet-Example
OTHER=Neighbour-Example
ABSENT=opendot-absent-ap
REAL_SLEEP=$(command -v sleep)
REAL_MV=$(command -v mv)
REAL_TR=$(command -v tr)
REAL_AWK=$(command -v awk)
REAL_GREP=$(command -v grep)
FAILS=0
TESTS=0
CASES=0
IN_PART=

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
status) ssid=TestNet-Example; [ ! -e "\$T/wpa/ssid" ] || ssid=\$(cat "\$T/wpa/ssid"); printf 'bssid=00:11:22:33:44:55\n'; [ -e "\$T/wpa/no_ssid" ] || printf 'ssid=%s\n' "\$ssid"; printf 'wpa_state=%s\nip_address=192.0.2.10\naddress=02:00:00:00:00:01\n' "\$(cat "\$T/wpa/state")"; [ ! -e "\$T/wpa/id" ] || echo "id=\$(cat "\$T/wpa/id")" ;;
get_network) [ ! -e "\$T/wpa/slow_get" ] || { read -r up idle < "\$T/proc/uptime"; echo "\$((\${up%.*} + 6)).42 \$idle" > "\$T/proc/uptime"; }; cat "\$T/wpa/flag" ;;
set_network) [ ! -e "\$T/wpa/slow_set" ] || { read -r up idle < "\$T/proc/uptime"; echo "\$((\${up%.*} + 3)).42 \$idle" > "\$T/proc/uptime"; }; [ ! -e "\$T/wpa/watch" ] || sed -n 's/^names_for=//p' "\$T/run/recover.state" >> "\$T/wpa/seen_for"; case "\$(cat "\$T/wpa/set_\$2" 2> /dev/null)" in FAIL) echo FAIL ;; SILENT) exit 1 ;; SLOWSILENT) read -r up idle < "\$T/proc/uptime"; echo "\$((\${up%.*} + 10)).42 \$idle" > "\$T/proc/uptime"; exit 1 ;; *) echo "\$4" > "\$T/wpa/live_\$2"; echo OK ;; esac ;;
scan_results) printf 'bssid / frequency / signal level / flags / ssid\n'; cat "\$T/wpa/scan" 2> /dev/null ;;
list_networks) [ ! -e "\$T/wpa/hold_list" ] || touch "\$T/run/recover-hold"; [ ! -e "\$T/wpa/slow_list" ] || { read -r up idle < "\$T/proc/uptime"; echo "\$((\${up%.*} + 6)).42 \$idle" > "\$T/proc/uptime"; }; [ -e "\$T/wpa/list_fails" ] && echo FAIL && exit 0; printf 'network id / ssid / bssid / flags\n'; cat "\$T/wpa/networks" ;;
scan) cat "\$T/wpa/scan_reply" 2> /dev/null || echo OK ;;
reconfigure) [ ! -e "\$T/wpa/renumbered" ] || { mv "\$T/wpa/renumbered" "\$T/wpa/networks"; echo 3 > "\$T/wpa/id"; }; cat "\$T/wpa/reconfigure_reply" 2> /dev/null || echo OK ;;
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
if [ "$1" = 15 ] && [ -p "$T/next$SUPERVISOR" ]; then
	echo "$PPID" > "$T/pid$SUPERVISOR"
	echo > "$T/checked$SUPERVISOR"
	[ "$(timeout --foreground 60 cat "$T/next$SUPERVISOR")" = check ] || kill "$PPID"
fi
exit 0
EOF
	cat > "$WORK/bin/mv" << EOF
#!/bin/sh
case "\$2" in
*/recover.state)
	if [ -e "\$T/failing_saves" ]; then
		n=\$((\$(cat "\$T/saves") + 1))
		echo "\$n" > "\$T/saves"
		case "\$(cat "\$T/failing_saves")" in *" \$n "* | " all ") exit 1 ;; esac
	fi
	;;
esac
exec $REAL_MV "\$@"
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

part() {
	IN_PART=$1
	case " $PARTS" in
	*" $1 "*) ;;
	*) no_part "part $1 is not started" ;;
	esac
	[ "$PART" = "$1" ]
}

no_part() {
	echo "FAIL $1"
	FAILS=$((FAILS + 1))
}

setup() {
	CASES=$((CASES + 1))
	[ "$IN_PART" = "$PART" ] || no_part "[$CASE] is outside the parts"
	T=$WORK/case-$CASES
	rm -rf "$T"
	mkdir -p "$T/run" "$T/proc/net" "$T/proc/1" "$T/proc/100" "$T/proc/200" "$T/wpa" "$T/sys/wlan0"
	SUPERVISOR=
	export T SUPERVISOR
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
	NAMES_CASE=
	cfg_sum=$(cksum < "$T/run/wpa_supplicant.conf")
}

CTRL_LINE=ctrl_interface=DIR=/run/wpa_supplicant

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
	PATH="$step_path:$PATH" OPENDOT_WIFI_RUN="$T/run" OPENDOT_WIFI_CTRL=/run/wpa_supplicant OPENDOT_PROC="$T/proc" \
		OPENDOT_SYSNET="$T/sys" OPENDOT_KMSG="$T/kmsg" OPENDOT_KILL="$WORK/bin/fakekill" \
		OPENDOT_WIFI_CALL_SECONDS="${CALL_SECONDS:-10}" "$@"
}

run_step() {
	with_step_env "$1" $SHELL_UNDER_TEST "$SINGLE"
}

supervise() {
	mkdir -p "$T/bin"
	mkfifo "$T/next$SUPERVISOR" "$T/checked$SUPERVISOR"
}

tell_supervisor() {
	timeout --foreground 60 sh -c 'echo "$1" > "$2"' sh "$1" "$T/next$SUPERVISOR"
}

supervised_check() {
	if [ -e "$T/supervisor$SUPERVISOR" ]; then
		tell_supervisor check
	else
		with_step_env "$T/bin:$WORK/bin" $SHELL_UNDER_TEST "$SCRIPT" run &
		echo $! > "$T/supervisor$SUPERVISOR"
	fi
	timeout --foreground 60 cat "$T/checked$SUPERVISOR" > /dev/null || check "the supervisor finishes its check" no yes
}

stop_supervisor() {
	[ -e "$T/supervisor$SUPERVISOR" ] || return 0
	tell_supervisor stop
	wait "$(cat "$T/supervisor$SUPERVISOR")" 2> /dev/null
	rm "$T/supervisor$SUPERVISOR"
}

kill_supervisor() {
	kill -9 "$(cat "$T/pid$SUPERVISOR")"
	wait "$(cat "$T/supervisor$SUPERVISOR")" 2> /dev/null
	rm "$T/supervisor$SUPERVISOR"
}

second() {
	SUPERVISOR=-second
	"$@"
	SUPERVISOR=
}

at() {
	echo "$1.42 9999.00" > "$T/proc/uptime"
	if [ -p "$T/next$SUPERVISOR" ]; then supervised_check; else run_step "$WORK/bin"; fi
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

stale_lease_before_second_renew() {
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
	with_step_env "$1" $SHELL_UNDER_TEST -c 'echo $$ > "$T/step.pid"; exec "$@"' sh $SHELL_UNDER_TEST "$SINGLE" 2> /dev/null &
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

fail_saves() {
	echo 0 > "$T/saves"
	echo " $* " > "$T/failing_saves"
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
	second stop_supervisor
	check "no reboot or driver reload" "$(grep -cE '^(reboot|halt|poweroff|rmmod|modprobe)' "$T/calls")" 0
	check "no second udhcpc" "$(count '^udhcpc')" 0
	check "lease never released" "$(count '^kill -USR2')" 0
	check "runtime configuration unchanged" "$(cksum < "$T/run/wpa_supplicant.conf")" "$cfg_sum"
	check "no configuration written by wpa_cli" "$(grep -E 'wpa_cli (save_config|set_network|add_network|remove_network|enable_network|disable_network)' "$T/calls" | grep -cvE "${NAMES_CASE:-^$}")" 0
	check "reconfigure requests" "$(count '^wpa_cli reconfigure$')" "${1:-0}"
	check "logs carry no SSID" "$(cat "$T/run/recover.log" "$T/kmsg" 2> /dev/null | grep -c -e "$SSID" -e "$OTHER" -e "$ABSENT")" 0
	check "logs carry no address" "$(cat "$T/run/recover.log" "$T/kmsg" 2> /dev/null | grep -cE '([0-9a-f]{2}:){5}|192\.0\.2\.')" 0
	check "no temporary files left" "$(find "$T/run" -name 'call.*' -o -name 'act.out' -o -name 'link-restore*' | wc -l | tr -d ' ')" 0
}

stubs
SINGLE=$WORK/opendot-wifi-recover
sed 's/^run) run ;;$/*) step ;;/' "$SCRIPT" > "$SINGLE"
grep -qxF '*) step ;;' "$SINGLE" || exit 1

if part 1; then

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
	printf "$CTRL_LINE\nnetwork={\n$1\n}\nnetwork={\nssid=\"%s\"\n}\n" "$OTHER" > "$T/run/wpa_supplicant.conf"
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
check "no second renew before 180 s" "$(logged 'renewing again')" 0
touch "$T/dhcp_ack"
run_until $((renewed + 180)) $((renewed + 240)) 15
check "second renew after the lost ACK" "$(logged 'renewing again')" 1
check "route restored" "$(grep -c '^wlan0' "$T/proc/net/route")" 1
check "recovery logged" "$(logged 'lease and gateway usable again')" 1
common_checks

CASE=stale-lease
setup
at 600
rm "$T/gateway_answers"
run_until 615 2700
check "renew after 60 s" "$(logged 'usable lease for 6[0-9] s, renewing')" 1
check "renew again after 180 s" "$(logged 'renewing again: sent USR1')" 1
check "renews: first, again, then spaced" "$(count '^kill -USR1 200$')" 3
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
check "second renew 180 s after the hold" "$(logged_at 'renewing again')" 1755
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
check "second renew 180 s after the hold" "$(logged_at 'renewing again')" 945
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
check "second renew 180 s after the hold" "$(logged_at 'renewing again')" 1710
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
check "no further signal" "$(count '^kill -USR')" 1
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
check "second renew 180 s after the first check without the hold" "$(logged_at 'renewing again')" 1695
check "renew comes first" "$(first_kill)" "kill -USR1 200"
common_checks

CASE=hold-keeps-old-lease-timers-over-pending-improv-restore
setup
at 600
rm "$T/gateway_answers"
run_until 615 810 15
check "renewed twice before the hold" "$(count '^kill -USR1 200$') $(state_value renew_done)$(state_value rebind_done) $(state_value lease_since)" "2 11 615"
: > "$T/run/improv-restore"
touch "$T/run/recover-hold"
run_until 825 1500 15
check "no reload and no signal under hold" "$(count '^wpa_cli reconfigure$') $(count '^kill -USR') $(markers)" "0 2 improv-restore"
check "old lease timers kept" "$(state_value renew_done)$(state_value rebind_done) $(state_value lease_since)" "11 615"
rm "$T/run/recover-hold"
run_until 1515 1530 15
check "one reload and one more renewal" "$(count '^wpa_cli reconfigure$') $(count '^kill -USR1 200$') $(markers)" "1 3 "
check "no further renew right after it" "$(count '^kill -USR1')" 3
run_until 1545 1695 15
check "no further renew 165 s after it" "$(count '^kill -USR1')" 3
run_until 1710 1725 15
check "second renew 180 s after the renewal" "$(grep 'renewing again' "$T/run/recover.log" | grep -v 'hold: would' | tail -n 1 | cut -d' ' -f1)" 1710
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
run_until 915 930 15
check "one more renew follows" "$(count '^kill -USR1 200$')" 2
common_checks

CASE=hold-at-the-gate-before-second-renew
setup
at 600
rm "$T/gateway_answers"
run_until 615 780 15
hold_at_gate 795
check "no second renew" "$(count '^kill -USR1')" 1
check "progress kept" "$(state_value rebind_done)" 0
run_until 810 900 15
check "second renew once the hold is gone" "$(count '^kill -USR1 200$')" 2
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
heal_signal USR1
at 735
check "renew sent once the signal works" "$(logged 'usable lease for 120 s, renewing: sent USR1')" 1
check "renew progress recorded" "$(state_value renew_done)" 1
run_until 750 900 15
check "second renew 180 s after the start" "$(logged_at 'renewing again')" 795
common_checks

CASE=dhcp-second-renew-fails
stale_lease_before_second_renew
fail_signal USR1
run_until 795 825 15
check "renew tried at every check" "$(count '^kill -USR1 200$')" 4
check "failures logged" "$(logged 'renewing again: could not send USR1')" 3
check "progress kept" "$(state_value rebind_done)" 0
heal_signal USR1
at 840
check "renew sent once" "$(logged 'renewing again: sent USR1')" 1
check "progress recorded" "$(state_value rebind_done) $(state_value next_dhcp)" "1 2640"
common_checks

CASE=dhcp-improv-renew-fails
stale_lease_before_second_renew
fail_signal USR1
lease_usable_again
: > "$T/run/improv-renew"
at 795
check "marker kept while the signal fails" "$(markers)" improv-renew
check "nothing logged as requested" "$(logged 'requested DHCP renewal after Improv')" 0
heal_signal USR1
at 810
check "marker used and removed" "$(markers)" ""
check "Improv renew logged" "$(logged 'requested DHCP renewal after Improv')" 1
run_until 825 1500 30
check "no further signal" "$(count '^kill -USR1 200$')" 3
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
check "second renew 180 s after the renew" "$(logged_at 'renewing again')" 900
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

CASE=dhcp-no-signal-while-the-watchdog-is-old
setup
printf 'ELF...healthy...' > "$T/proc/1/exe"
at 600
rm "$T/gateway_answers"
run_until 615 900 15
check "no signal" "$(count '^kill -USR')" 0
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
mkdir "$T/run/recover.state.new"
at 4315 2> /dev/null
check "the difference is seen" "$(logged 'networks in memory differ')" 1
rmdir "$T/run/recover.state.new"
touch "$T/wpa/hung"
at 4330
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

fi

if part 2; then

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

for held in 45 300; do
	CASE=improv-holds-the-lock-for-$held-s
	setup
	supervise
	at 100
	touch "$T/wpa/hung"
	run_until 115 1990
	exec 8>> "$T/run/recover.lock"
	flock -n 8
	calls_before=$(grep -vc "^sleep " "$T/calls")
	run_until 2005 $((2005 + held)) 15
	check "nothing is asked meanwhile" "$(grep -vc "^sleep " "$T/calls")" "$calls_before"
	flock -u 8
	exec 8>&-
	run_until $((2020 + held)) 9100 15
	check "one restart in spite of it" "$(count '^wpa_supplicant ') $(count '^kill ')" "1 1"
	[ "$held" = 45 ] && latest=4330 || latest=7030
	check_le "at the first due time after 3900 s of silence" "$(logged_at 'restarted wpa_supplicant')" "$latest"
	common_checks
done

CASE=no-single-check-in-the-installed-script
setup
at_start=$(find "$T/run" | sort)
with_step_env "$WORK/bin" $SHELL_UNDER_TEST "$SCRIPT" step > "$T/said"
check "refused" "$?" 1
check "the usage names no such command" "$(grep -c 'step' "$T/said") $(grep -c '^Usage: ' "$T/said")" "0 1"
check "nothing asked, nothing written" "$(wc -c < "$T/calls" | tr -d ' ') $(find "$T/run" | sort)" "0 $at_start"

CASE=half-written-state
setup
at 600
scans_stuck
run_until 615 1185
good=$SINGLE
SINGLE=$T/faulty
{
	head -n 1 "$good"
	printf 'echo() {\n\tcase "$1" in boot_restarts=*) [ ! -e "$T/echo_fails" ] || return 1 ;; esac\n\tcommand echo "$@"\n}\n'
	tail -n +2 "$good"
} > "$SINGLE"
touch "$T/echo_fails"
state_sum=$(cksum < "$T/run/recover.state")
at 1215
check "nothing stopped or started" "$(count '^kill ') $(count '^wpa_supplicant ')" "0 0"
check "reason logged" "$(logged 'the restart cannot be recorded')" 1
check "the last complete state stays" "$(cksum < "$T/run/recover.state")" "$state_sum"
rm "$T/echo_fails"
at 1245
check "restart once every line can be written" "$(count '^wpa_supplicant ')" 1
SINGLE=$good
common_checks

for used in 0 1; do
	CASE=state-from-before-the-exception-$used
	setup
	supervise
	at 600
	touch "$T/wpa/hung"
	at 615
	stop_supervisor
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
	printf "$CTRL_LINE\n"'network={\n\tssid="%s"\n\tpsk="first-example"\n}\nnetwork={\n\tssid="%s"\n\tpsk="second-example"\n\tdisabled=1\n}\n' \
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
PATH="$T/beatbin:$WORK/bin:$PATH" OPENDOT_WIFI_RUN="$T/run" OPENDOT_WIFI_CTRL=/run/wpa_supplicant OPENDOT_PROC="$T/proc" \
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
out=$(PATH="$WORK/bin:$PATH" OPENDOT_WIFI_RUN="$T/run" OPENDOT_WIFI_CTRL=/run/wpa_supplicant OPENDOT_PROC="$T/proc" \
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
printf "$CTRL_LINE\n"'network={\nssid=6c6162225cc3a9\n}\n' > "$T/run/wpa_supplicant.conf"
hex_compare() {
	printf '0\t%s\tany\t[CURRENT]\n' "$1" > "$T/wpa/networks"
	PATH="$WORK/bin:$PATH" OPENDOT_WIFI_RUN="$T/run" OPENDOT_WIFI_CTRL=/run/wpa_supplicant OPENDOT_PROC="$T/proc" \
		OPENDOT_SYSNET="$T/sys" OPENDOT_KMSG="$T/kmsg" $SHELL_UNDER_TEST "$SCRIPT" diag |
		grep -c '^networks in memory match the runtime file$'
}
check "hex profile with escaped characters matches" "$(hex_compare 'lab\"\\\xc3\xa9')" 1
check "another SSID with the same profile count refuses restart" "$(hex_compare other)" 0
printf "$CTRL_LINE\n"'network={\nssid=616\n}\n' > "$T/run/wpa_supplicant.conf"
check "odd hex length refuses restart" "$(hex_compare a)" 0
printf "$CTRL_LINE\n"'network={\nssid=616263\n' > "$T/run/wpa_supplicant.conf"
check "unclosed block refuses restart" "$(hex_compare abc)" 0

CASE=one-failed-save-before-the-restart
setup
supervise
at 600
scans_stuck
run_until 615 1200
fail_saves 1
at 1215
check "nothing stopped" "$(count '^kill ') $(logged 'the restart cannot be recorded')" "0 1"
check "nothing counted" "$(state_value episode_restarts) $(state_value boot_restarts)" "0 0"
at 1230
check "restart at the next check" "$(count '^kill ') $(count '^wpa_supplicant ')" "1 1"
run_until 1245 4500
check "all three restarts of the episode" "$(count '^wpa_supplicant ')" 3
common_checks

CASE=one-failed-save-before-the-restart-without-the-comparison
setup
supervise
at 600
touch "$T/wpa/hung"
run_until 615 4800 45
fail_saves 1
at 4845
check "nothing stopped" "$(count '^kill ') $(logged 'the restart cannot be recorded')" "0 1"
check "exception not spent" "$(state_value silent_restart)" 0
at 4860
check "restart at the next check" "$(count '^kill ') $(count '^wpa_supplicant ')" "1 1"
run_until 4920 9900 60
check "still one per episode" "$(count '^wpa_supplicant ')" 1
common_checks

CASE=one-failed-save-at-the-end-of-an-episode
setup
supervise
at 600
touch "$T/wpa/hung"
run_until 615 4815 60
check "exception used" "$(count '^wpa_supplicant ') $(state_value silent_restart)" "1 1"
rm "$T/wpa/hung"
fail_saves 1
at 4830
touch "$T/wpa/hung"
run_until 4845 9045 60
check "the next episode has its exception" "$(count '^wpa_supplicant ')" 2
common_checks

CASE=one-failed-save-after-a-failed-restart
setup
supervise
at 600
scans_stuck
run_until 615 1200
touch "$T/wpa_start_fails"
fail_saves 2
at 1215
check "three starts failed" "$(count '^kill ') $(count '^wpa_supplicant ')" "1 3"
rm "$T/wpa_start_fails"
mkdir "$T/proc/900"
echo wpa_supplicant > "$T/proc/900/comm"
echo 900 > "$T/run/wpa_supplicant.pid"
run_until 1230 3600 30
check "never again in this boot" "$(count '^kill 900$')" 0
common_checks

fi

cycle_downs() {
	count '^ip link set wlan0 down'
}

if part 3; then

for failing in 1 2 '1 2' all; do
	CASE=link-cycle-with-failed-saves-$failing
	setup
	supervise
	at 600
	disassociate_no_scan
	run_until 615 900
	fail_saves $failing
	run_until 915 1200
	check "one cycle in 300 s" "$(cycle_downs)" 1
	at 1215
	check "the next one on time" "$(cycle_downs)" 2
	common_checks
done

several_actions() {
	setup
	supervise
	at 600
	scans_stuck
	run_until 615 1200
	fail_saves "$1"
	for s in 1215 1230 1245 1260; do at "$s"; done
	associate
	for s in 1275 1290 1305; do at "$s"; done
	disassociate_ap_missing
	at 1320
	associate
	for s in 1335 1350; do at "$s"; done
	rm "$T/gateway_answers"
	for s in 1365 1425 1440 1545 1560; do at "$s"; done
	action_calls=$(grep -E '^(kill|wpa_supplicant|ip link|wpa_cli (scan|reassociate)$)' "$T/calls" | sed 's/ -c .*//')
}

CASE=no-failed-save
several_actions none
expected=$action_calls
attempts=$(cat "$T/saves")
check "every kind of action" \
	"$(count '^wpa_supplicant ') $(cycle_downs) $(count '^kill -USR1')" "1 2 4"
common_checks
for failing in $(seq 1 "${attempts:-0}"); do
	CASE=one-failed-save-$failing-of-$attempts
	several_actions "$failing"
	if [ "$failing" = 1 ]; then
		check "the due link cycle goes before the restart that cannot be recorded" \
			"$(echo "$action_calls" | grep -B1 '^kill 100$' | head -n 1)" "wpa_cli reassociate"
		check "nothing twice and nothing left out" "$(echo "$action_calls" | sort)" "$(echo "$expected" | sort)"
	else
		check "the same actions" "$action_calls" "$expected"
	fi
	common_checks
done

compared() {
	PATH="$WORK/bin:$PATH" OPENDOT_WIFI_RUN="$T/run" OPENDOT_WIFI_CTRL=/run/wpa_supplicant OPENDOT_PROC="$T/proc" \
		OPENDOT_SYSNET="$T/sys" OPENDOT_KMSG="$T/kmsg" timeout --foreground 20 $SHELL_UNDER_TEST "$SCRIPT" diag |
		sed -n -e 's/^networks in memory match the runtime file$/match/p' \
			-e 's/^networks in memory differ from the runtime file$/differ/p' \
			-e 's/^the runtime file is not fully understood$/unreadable/p' \
			-e 's/^the list of networks in memory may be cut$/cut/p'
}

CASE=configuration-files
sh "$ROOT/tools/wifi-config-cases.sh" "$WORK/configs"
setup
echo "600.42 9999.00" > "$T/proc/uptime"
for config in "$WORK/configs/"*.conf; do
	name=${config##*/}
	name=${name%.conf}
	expected=$(cat "$WORK/configs/$name.compared")
	[ "$expected" = match ] && after_adding=differ || after_adding=unreadable
	sed "s|^ctrl_interface=.*|$CTRL_LINE|" "$config" > "$T/run/wpa_supplicant.conf"
	if [ -e "$WORK/configs/$name.list" ]; then
		cp "$WORK/configs/$name.list" "$T/wpa/networks"
		check "$name" "$(compared)" "$expected"
		printf '9\tadded\tany\t\n' >> "$T/wpa/networks"
		check "$name with a network added at run time" "$(compared)" "$after_adding"
	else
		grep '^network' "$config" | sed 's/.*/0\ta\tany\t/' > "$T/wpa/networks"
		check "$name" "$(compared)" "$expected"
		printf '9\tadded\tany\t\n' >> "$T/wpa/networks"
		check "$name with a network added at run time" "$(compared)" "$after_adding"
	fi
done
rm "$T/run/wpa_supplicant.conf"
check "no file" "$(compared)" unreadable
check "all files compared" "$(find "$WORK/configs" -name '*.conf' | wc -l | tr -d ' ')" 128

from_file() {
	setup
	supervise
	at 600
	scans_stuck
	printf "$CTRL_LINE\nupdate_config=0\n$1" > "$T/run/wpa_supplicant.conf"
	printf "$2" > "$T/wpa/networks"
	cfg_sum=$(cksum < "$T/run/wpa_supplicant.conf")
	run_until 615 4875 60
}

not_understood() {
	CASE=no-restart-$1
	from_file "$2" "$3"
	check "nothing stopped or started" "$(count '^kill ') $(count '^wpa_supplicant ')" "0 0"
	check "reason logged" "$(($(logged 'the runtime file is not fully understood') >= 4))" 1
	check "link cycles go on" "$(cycle_downs) $(logged '(12 of 12)')" "12 1"
	check "scan requests go on" "$(($(count '^wpa_cli scan$') >= 10))" 1
	check "reassociations go on" "$(($(count '^wpa_cli reassociate$') >= 10))" 1
	common_checks
}

mine="ssid=\"$SSID\""
other="ssid=\"$OTHER\""
only="0\t$SSID\tany\t\n"
fire_os="network={\n\t$mine\n\tscan_ssid=1\n\tpsk=\"example-passphrase\"\n\tkey_mgmt=WPA-PSK\n\tpriority=1\n\tmax_oper_chwidth=1\n"

CASE=fire-os-style-file
from_file "$fire_os}\n" "$only"
check "restarts" "$(count '^wpa_supplicant ')" 3
check_le "the first after 600 s" 1200 "$(logged_at 'restarted wpa_supplicant')"
check_le "and not much later" "$(logged_at 'restarted wpa_supplicant')" 1275
common_checks

CASE="end-comment-and-changed-scan-ssid"
from_file "network={\n\t$mine\n\tkey_mgmt=NONE\n}\n# end\n" "$only"
check "restarts" "$(count '^wpa_supplicant ')" 3
common_checks
for scan in "" "\tscan_ssid=0\n" "\tscan_ssid=1\n"; do
	for end in "# end" "# end\n"; do
		printf "$CTRL_LINE\nupdate_config=0\nnetwork={\n\t$mine\n\tkey_mgmt=NONE\n$scan}\n$end" > "$T/run/wpa_supplicant.conf"
		check "scan_ssid '$scan' and '$end'" "$(compared)" match
	done
done

S41=$ROOT/buildroot/board/cannoli/rootfs-overlay/etc/init.d/S41wifi
{
	sed -n '/^[A-Z_]*=/p; /^build_conf() {$/,/^}$/p' "$S41"
	echo 'CONF=$1 RUN_CONF=$2 PROBE_IDS=$3 CTRL=/run/wpa_supplicant'
	echo 'build_conf "$4" "$5"'
} > "$WORK/build-conf"

for search in "" all own; do
	case "$search" in all) named=2 ;; own) named=1 ;; *) named=0 ;; esac
	CASE=written-by-S41wifi-${search:-without-a-search-by-name}
	setup
	supervise
	at 600
	scans_stuck
	printf 'country=CZ\nnetwork={\n\tssid="%s"\n\tpsk="example-passphrase"\n}\n' "$SSID" > "$T/main.conf"
	printf 'country=CZ\nnetwork={\n\tssid="%s"\n\tkey_mgmt=NONE\n\tpriority=4\n}\n' "$OTHER" > "$T/fallback.conf"
	$SHELL_UNDER_TEST "$WORK/build-conf" "$T/main.conf" "$T/run/wpa_supplicant.conf" "$T/run/probe-ids" "$T/fallback.conf" "$search"
	check "networks searched for by name" "$(grep -c 'scan_ssid=1' "$T/run/wpa_supplicant.conf")" "$named"
	check "the fallback network is below" "$(grep -c 'priority=-1' "$T/run/wpa_supplicant.conf")" 1
	check "marked as complete" "$(tail -n 1 "$T/run/wpa_supplicant.conf")" "# end"
	printf '0\t%s\tany\t\n1\t%s\tany\t\n' "$SSID" "$OTHER" > "$T/wpa/networks"
	cfg_sum=$(cksum < "$T/run/wpa_supplicant.conf")
	check "compared" "$(compared)" match
	run_until 615 4875 60
	check "restarts" "$(count '^wpa_supplicant ')" 3
	common_checks
done

not_understood fire-os-style-file-with-an-unlisted-field "$fire_os\tbssid=02:00:00:00:00:01\n}\n" "$only"
not_understood comment-after-a-brace "network={\n$mine\n} # end\n" "$only"
not_understood repeated-name "network={\n$mine\n$other\nkey_mgmt=NONE\n}\n" "${only}1\t$OTHER\tany\t\n"
not_understood comment-and-wrong-number "network={\n$mine # note\npriority=08\n}\n" "$only"
not_understood nul-after-a-name "network={\n$mine\000\n}\n" "0\t$OTHER\tany\t\n"
not_understood name-after-a-long-comment "network={\n$mine # note\n#\000$(printf '%1997s' '')$other\nkey_mgmt=NONE\n}\n" "$only"
not_understood unlisted-field-beside-a-disabled-network "network={\n$mine\nid_str=\"main\"\n}\nnetwork={\n$other\n}\n" "0\t$SSID\tany\t[DISABLED]\n1\t$OTHER\tany\t\n"

CASE=comparison-cannot-read-the-list
setup
supervise
at 600
touch "$T/wpa/status_silent" "$T/wpa/list_fails"
run_until 615 4485 30
check "put off" "$(count '^kill ') $(logged 'cannot be read, put off')" "0 4"
run_until 4515 10500 60
check "one restart in the episode" "$(count '^wpa_supplicant ') $(count '^kill ')" "1 1"
check "later attempts refused" "$(($(logged 'the one restart without the comparison is used') > 0))" 1
common_checks

damaged() {
	printf "$CTRL_LINE\n$2" > "$T/run/wpa_supplicant.conf"
	printf "$3" > "$T/wpa/networks"
	check "$1" "$(compared)" "$4"
}

stub() {
	printf '#!/bin/sh\n%s\n' "$2" > "$T/bin/$1"
	chmod +x "$T/bin/$1"
}

CASE=read-that-fails-after-the-first-network
setup
supervise
stub tr "[ \"\$1\" = '\\000' ] && head -n 4 && exit 1; exec $REAL_TR \"\$@\""
at 600
scans_stuck
printf "$CTRL_LINE\nnetwork={\n$mine\n}\nnetwork={\n$other\n}\n" > "$T/run/wpa_supplicant.conf"
cfg_sum=$(cksum < "$T/run/wpa_supplicant.conf")
run_until 615 3015 60
check "nothing stopped or started" "$(count '^kill ') $(count '^wpa_supplicant ')" "0 0"
check "reason logged" "$(($(logged 'the runtime file is not fully understood') >= 2))" 1
common_checks

for ending in 'exit 1' 'kill -9 $$'; do
	CASE="read-that-ends-with-${ending%% *}-behind-a-list-in-the-file"
	setup
	supervise
	stub tr "[ \"\$1\" = '\\000' ] && head -n 7 && $ending; exec $REAL_TR \"\$@\""
	at 600
	scans_stuck
	printf "$CTRL_LINE\nnetwork={\nssid=\"a\"\nkey_mgmt=NONE\n}\nnetwork id / ssid / bssid / flags\n0\ta\tany\t\nnetwork={\nssid=\"b\"\nkey_mgmt=NONE\n}\n" > "$T/run/wpa_supplicant.conf"
	cfg_sum=$(cksum < "$T/run/wpa_supplicant.conf")
	printf '0\tb\tany\t\n' > "$T/wpa/networks"
	run_until 615 3015 60
	check "nothing stopped or started" "$(count '^kill ') $(count '^wpa_supplicant ')" "0 0"
	check "reason logged" "$(($(logged 'the runtime file is not fully understood') >= 2))" 1
	common_checks
done

CASE=reader-that-fails-while-the-list-answers
setup
supervise
stub awk "[ -n \"\${LIST_HEADER:-}\${CTRL:-}\" ] && exit 2; exec $REAL_AWK \"\$@\""
at 600
scans_stuck
touch "$T/wpa/status_silent"
run_until 615 5415 60
check "nothing stopped or started" "$(count '^kill ') $(count '^wpa_supplicant ')" "0 0"
check "reason logged" "$(($(logged 'the runtime file is not fully understood') >= 4))" 1
check "the exception is not used" "$(state_value silent_restart)" 0
common_checks

CASE=runtime-file-that-is-a-pipe
setup
at 600
scans_stuck
run_until 615 1185
rm "$T/run/wpa_supplicant.conf"
mkfifo "$T/run/wpa_supplicant.conf"
echo "1215.42 9999.00" > "$T/proc/uptime"
with_step_env "$WORK/bin" timeout --foreground 20 $SHELL_UNDER_TEST "$SINGLE"
check "the check ends" "$?" 0
check "reason logged" "$(logged 'not a readable regular file')" 1
check "nothing stopped or started" "$(count '^kill ') $(count '^wpa_supplicant ')" "0 0"
check "diag ends" "$(compared)" unreadable

CASE=size-of-the-runtime-file
setup
for bytes in 65536 65537; do
	[ "$bytes" = 65536 ] && expected=match || expected=unreadable
	write_conf "$SSID"
	left=$((bytes - $(wc -c < "$T/run/wpa_supplicant.conf")))
	awk -v left="$left" 'BEGIN { while (left > 200) { printf "#%98s\n", ""; left -= 100 } printf "#%" left - 2 "s\n", "" }' >> "$T/run/wpa_supplicant.conf"
	check "bytes written" "$(($(wc -c < "$T/run/wpa_supplicant.conf")))" "$bytes"
	check "$bytes bytes" "$(compared)" "$expected"
done

CASE=directory-in-place-of-the-runtime-file
setup
at 600
scans_stuck
run_until 615 1185
rm "$T/run/wpa_supplicant.conf"
mkdir "$T/run/wpa_supplicant.conf"
echo a > "$T/run/wpa_supplicant.conf/small"
at 1215
check "reason logged" "$(logged 'not a readable regular file')" 1
check "nothing stopped or started" "$(count '^kill ') $(count '^wpa_supplicant ')" "0 0"

for failure in too-large grep-fails restoration-without-a-file; do
	CASE=file-failure-is-not-silence-$failure
	setup
	supervise
	stub grep "case \"\$*\" in *network*wpa_supplicant.conf) [ ! -e \"\$T/grep_fails\" ] || exit 2 ;; esac; exec $REAL_GREP \"\$@\""
	at 600
	touch "$T/wpa/status_silent"
	printf '2\tadded\tany\t\n' >> "$T/wpa/networks"
	cp "$T/run/wpa_supplicant.conf" "$T/small"
	case $failure in
	too-large) awk 'BEGIN { for (i = 0; i < 700; i++) printf "#%98s\n", "" }' >> "$T/run/wpa_supplicant.conf" ;;
	grep-fails) touch "$T/grep_fails" ;;
	restoration-without-a-file)
		echo FAIL > "$T/wpa/reconfigure_reply"
		: > "$T/run/improv-restore"
		rm "$T/run/wpa_supplicant.conf"
		;;
	esac
	run_until 615 4785 30
	check "four attempts refused" "$(logged 'not restarting wpa_supplicant')" 4
	cp "$T/small" "$T/run/wpa_supplicant.conf"
	rm -f "$T/run/improv-restore" "$T/grep_fails"
	touch "$T/wpa/list_fails"
	run_until 4815 6615 30
	check "nothing stopped or started" "$(count '^kill ') $(count '^wpa_supplicant ')" "0 0"
	check "the exception is not used" "$(state_value silent_restart)" 0
	common_checks "$(count '^wpa_cli reconfigure$')"
done

CASE=damaged-files
setup
echo "600.42 9999.00" > "$T/proc/uptime"
pair='network={\nssid="a"\n}\nnetwork={\nssid="b"\n}\n'
a='0\ta\tany\t\n'
b='1\tb\tany\t\n'
damaged "extra brace" "$pair}\n" "$a$b" unreadable
damaged "extra brace, one network removed" "$pair}\n" "$a" unreadable
damaged "extra brace, one network added" "$pair}\n" "$a${b}2\tc\tany\t\n" unreadable
damaged "extra brace, one network disabled" "$pair}\n" "$a"'1\tb\tany\t[DISABLED]\n' unreadable
damaged "extra brace, another order" "$pair}\n" "$b$a" unreadable
damaged "wrong flag, same name" 'network={\nssid="a"\ndisabled=3\n}\n' "$a" unreadable
damaged "wrong flag, another name" 'network={\nssid="a"\ndisabled=3\n}\n' "$b" unreadable
damaged "wrong name, same flag" 'network={\nssid=616\ndisabled=1\n}\n' '0\ta\tany\t[DISABLED]\n' unreadable
damaged "wrong name, another flag" 'network={\nssid=616\ndisabled=1\n}\n' "$a" unreadable
damaged "wrong line, another name" 'network={\nssid="a"\npsk\n}\n' "$b" unreadable
damaged "first block not closed" 'network={\nssid="a"\nnetwork={\nssid="b"\n}\n' "$a$b" unreadable
damaged "first block not closed, another second" 'network={\nssid="a"\nnetwork={\nssid="b"\n}\n' "$a$a" unreadable
damaged "last block not closed, another name" 'network={\nssid="a"\n' "$b" unreadable
damaged "wrong opening line, another name" 'network = {\nssid="a"\n}\n' "$b" unreadable
swallowed='cred={\nnetwork={\nssid="b"\n}\n'
damaged "open cred, its network in memory" 'network={\nssid="a"\n}\n'"$swallowed" "$a$b" unreadable
damaged "open cred, its network missing" 'network={\nssid="a"\n}\n'"$swallowed" "$a" unreadable
damaged "wrong second name, the first in memory" 'network={\nssid="a"\nssid=1\n}\n' "$a" unreadable
damaged "wrong second name, the first missing" 'network={\nssid="a"\nssid=1\n}\n' "$b" unreadable
damaged "the same name twice" 'network={\nssid="a"\nssid="a"\n}\n' "$a" unreadable
damaged "wrong second flag" 'network={\nssid="a"\ndisabled=1\ndisabled=2x\n}\n' '0\ta\tany\t[DISABLED]\n' unreadable
damaged "another control socket" 'ctrl_interface=/run/other\nnetwork={\nssid="a"\n}\n' "$a" unreadable
damaged "NUL after a value" 'network={\nssid="a"\000\n}\n' "$a" unreadable
damaged "NUL after a name" 'network={\nssid="a\000"\n}\n' "$b" unreadable
damaged "a line like the header of the list" 'network={\nssid="a"\n}\nnetwork id / ssid / bssid / flags' "$a" unreadable
printf 'network={\nssid="a"\n}\n' > "$T/run/wpa_supplicant.conf"
printf "$a" > "$T/wpa/networks"
check "no control socket" "$(compared)" unreadable

long_list() {
	i=0
	while [ "$i" -lt "$1" ]; do
		printf '%s\tnetwork-with-a-long-name-and-%03d\tany\t\n' "$i" "$i"
		i=$((i + 1))
	done
}

long_config() {
	printf "$CTRL_LINE\n"
	long_list "$1" | cut -f2 | sed 's/.*/network={\nssid="&"\n}/'
}

CASE=long-lists
setup
echo "600.42 9999.00" > "$T/proc/uptime"
long_config 99 > "$T/run/wpa_supplicant.conf"
long_list 99 > "$T/wpa/networks"
bytes=$(long_list 99 | wc -c)
check "the hundredth row does not fit any more" "$((bytes + 34 < 4096 && bytes + 34 + 41 >= 4096))" 1
check "a complete reply near the limit" "$(compared)" cut
printf 'network={\nssid="more"\n}\n' >> "$T/run/wpa_supplicant.conf"
check "more networks in the file" "$(compared)" cut
sed -i 's/and-050/and-xyz/' "$T/run/wpa_supplicant.conf"
check "a difference in the visible part" "$(compared)" differ
long_config 80 > "$T/run/wpa_supplicant.conf"
long_list 80 > "$T/wpa/networks"
check "a long list below the limit" "$(compared)" match

CASE=cut-list-never-restarts
setup
supervise
at 600
scans_stuck
long_config 99 > "$T/run/wpa_supplicant.conf"
cfg_sum=$(cksum < "$T/run/wpa_supplicant.conf")
long_list 99 > "$T/wpa/networks"
run_until 615 6000 60
check "nothing stopped" "$(count '^kill ')" 0
check "reason logged" "$(($(logged 'the list of networks in memory may be cut') > 3))" 1
common_checks

CASE=saves-fail-for-good-and-the-other-steps-go-on
setup
supervise
at 600
scans_stuck
run_until 615 1200
: > "$T/calls"
fail_saves all
run_until 1215 2250 45
check "nothing stopped" "$(count '^kill ') $(count '^wpa_supplicant ')" "0 0"
check "restart attempts" "$(($(logged 'the restart cannot be recorded') > 20))" 1
check "link cycles go on" "$(($(cycle_downs) >= 3))" 1
check "scan requests go on" "$(($(count '^wpa_cli scan$') >= 5))" 1
check "reassociations go on" "$(($(count '^wpa_cli reassociate$') >= 3))" 1
common_checks

fi

if part 4; then

asked_and_written() {
	echo "$(grep -vc '^sleep ' "$T/calls") $(cat "$T/run/recover.state" "$T/run/recover.beat" "$T/run/recover.log" 2> /dev/null | cksum)"
}

second_waits() {
	unchanged=$(asked_and_written)
	second at "$1" 2> /dev/null
	[ "$(asked_and_written)" = "$unchanged" ] || check "the second supervisor only waits at $1" no yes
}

for lost in nothing file content reading; do
	CASE=two-supervisors-while-saves-fail-lost-$lost
	setup
	supervise
	second supervise
	at 600
	second_waits 600
	disassociate_no_scan
	fail_saves all
	for now in $(seq 615 15 2400); do
		case "$lost-$now" in
		file-900) rm "$T/run/recover.state" ;;
		content-900) : > "$T/run/recover.state" ;;
		reading-900) chmod 000 "$T/run/recover.state" ;;
		esac
		at "$now"
		second_waits "$now"
	done
	check "a link cycle each 300 s" "$(cycle_downs) $(logged '(5 of 12)')" "5 1"
	check "nothing restarted" "$(count '^kill ')" 0
	common_checks
done

CASE=two-supervisors-and-a-short-disconnect
setup
supervise
second supervise
at 100
second_waits 100
scans_stuck
touch "$T/wpa/status_silent" "$T/wpa/list_fails"
fail_saves all
for now in $(seq 115 60 4255); do
	at "$now"
	second_waits "$now"
done
state=$(cat "$T/wpa/state")
echo DISCONNECTED > "$T/wpa/state"
rm "$T/wpa/status_silent" "$T/wpa/list_fails"
second_waits 4300
at 4300
echo "$state" > "$T/wpa/state"
touch "$T/wpa/status_silent" "$T/wpa/list_fails"
rm "$T/failing_saves"
for now in $(seq 4315 60 8155); do
	second_waits "$now"
	at "$now"
done
check "no restart from the old outage" "$(count '^kill ')" 0
common_checks

CASE=takeover-keeps-the-limits
setup
supervise
second supervise
at 600
scans_stuck
run_until 615 3015 60
check "three restarts" "$(count '^wpa_supplicant ')" 3
associate
at 3075
scans_stuck
run_until 3090 4590
check "five restarts" "$(count '^wpa_supplicant ') $(state_value boot_restarts)" "5 5"
second_waits 4605
kill_supervisor
second at 5490
check "the second supervisor does the sixth" "$(count '^wpa_supplicant ') $(state_value boot_restarts)" "6 6"
for now in 5505 5520 6390 6405 6420 7290 7305; do
	second at "$now"
done
check "the sixth is the last" "$(count '^wpa_supplicant ') $(count '^kill [0-9]')" "6 6"
common_checks

CASE=takeover-keeps-the-exception
setup
supervise
second supervise
at 600
scans_stuck
touch "$T/wpa/hung"
for now in $(seq 660 120 5340); do
	at "$now"
	second_waits "$now"
done
check "one restart" "$(count '^kill [0-9]') $(state_value silent_restart)" "1 1"
kill_supervisor
for now in $(seq 5355 120 10155); do
	second at "$now"
done
check "no other restart without the comparison" "$(count '^kill [0-9]')" 1
common_checks

CASE=killed-while-a-command-hangs
setup
supervise
at 600
disassociate_no_scan
run_until 615 900
hook down "echo \$\$ > '$T/hanging'; kill -9 \"\$(cat '$T/pid')\"; exec '$REAL_SLEEP' 30"
echo "915.42 9999.00" > "$T/proc/uptime"
tell_supervisor check
wait "$(cat "$T/supervisor")" 2> /dev/null
rm "$T/supervisor"
check "the command still hangs" "$(kill -0 "$(cat "$T/hanging")" && echo yes)" yes
check "both locks are free" "$(flock -w 5 "$T/run" echo run) $(flock -w 5 "$T/run/recover.lock" echo check)" "run check"
kill -9 "$(cat "$T/hanging")"
rm "$T/hook_down"
at 930
check "the next supervisor finds the link up and drops the record" "$(link) $(cat "$T/run/link-restore" 2> /dev/null)" "0x1003 "
rm -f "$T/run/call."*
common_checks

limits() {
	case "$2-$offset" in
	once-600 | once-4440 | for-a-while-600 | for-a-while-4440 | for-good-1560) fail_saves all ;;
	esac
	at "$now"
	case "$2-$offset" in once-* | for-a-while-840 | for-a-while-4680) rm -f "$T/failing_saves" ;; esac
	case "$1-$offset" in
	two-*) second_waits "$now" ;;
	restarted-600 | restarted-1560 | restarted-4440) stop_supervisor ;;
	esac
}

limits_case() {
	CASE=limits-$1-saves-fail-$2-$3-file
	setup
	supervise
	[ "$1" != two ] || second supervise
	case "$3" in damaged*) echo '}' >> "$T/run/wpa_supplicant.conf" ;; esac
	cfg_sum=$(cksum < "$T/run/wpa_supplicant.conf")
	by_episode=
	start=600
	for outage in stuck silent stuck; do
		offset=-60
		now=$((start + offset))
		limits "$1" "$2"
		before=$(count '^kill [0-9]')
		scans_stuck
		times="0 60 120 180 600 720 840 1560 1680 2520 2640 3480 3600"
		case "$3-$outage" in
		*differing-*)
			printf '2\tadded\tany\t\n' >> "$T/wpa/networks"
			times="0 60 120 180 600 720 840 1560 1680 4440 4560"
			[ "$outage" = stuck ] || touch "$T/wpa/status_silent"
			;;
		same-silent | damaged-silent)
			touch "$T/wpa/hung"
			times=$(seq 0 120 5400)
			;;
		esac
		for offset in $times; do
			now=$((start + offset))
			limits "$1" "$2"
		done
		by_episode="$by_episode$(($(count '^kill [0-9]') - before)) "
		rm -f "$T/wpa/hung" "$T/wpa/status_silent"
		associate
		start=$((start + 6000))
	done
	case "$1-$2-$3" in
	*differing) expected="0 0 0 " ;;
	*-for-good-same) expected="1 0 0 " ;;
	*-for-good-*) expected="0 0 0 " ;;
	restarted-*-same) expected="3 0 3 " ;;
	*-same) expected="3 1 2 " ;;
	restarted-*) expected="0 0 0 " ;;
	*) expected="0 1 0 " ;;
	esac
	check "restarts in each episode" "$by_episode" "$expected"
	common_checks
}

for failing in never once for-a-while for-good; do
	for config in same damaged differing damaged-and-differing; do limits_case one "$failing" "$config"; done
done

for failing in never once for-a-while for-good; do
	for config in same damaged differing damaged-and-differing; do limits_case two "$failing" "$config"; done
done

for failing in never once for-a-while for-good; do
	for config in same damaged differing damaged-and-differing; do limits_case restarted "$failing" "$config"; done
done

fi

if part 5; then

# shellcheck disable=SC2034
write_record() {
	(
		NAMES=$T/run/names
		RUN_CONF=$T/run/wpa_supplicant.conf
		own=$1
		shift
		added="$*"
		written=$(sha256sum < "$RUN_CONF")
		eval "$(sed -n '/^write_names() {$/,/^}$/p' "$ROOT/buildroot/board/cannoli/rootfs-overlay/etc/init.d/S41wifi")"
		write_names
	) 2> /dev/null
}

networks_of() {
	printf '%s\n' "$CTRL_LINE" > "$T/run/wpa_supplicant.conf"
	: > "$T/wpa/networks"
	row=0
	while [ "$row" -lt "$1" ]; do
		printf 'network={\n\tssid="net%s"\n\tpsk="example-passphrase"\n\tscan_ssid=1\n}\n' "$row" >> "$T/run/wpa_supplicant.conf"
		printf '%s\tnet%s\tany\t\n' "$row" "$row" >> "$T/wpa/networks"
		row=$((row + 1))
	done
	cfg_sum=$(cksum < "$T/run/wpa_supplicant.conf")
}

names_case() {
	CASE=$1
	setup
	NAMES_CASE='^wpa_cli set_network [0-9]+ scan_ssid [01]$'
	networks_of "${4:-3}"
	write_record "$2" $3
	join 0
}

join() {
	echo COMPLETED > "$T/wpa/state"
	echo "$1" > "$T/wpa/id"
	printf '00:11:22:33:44:55\t2412\t-50\t[WPA2-PSK-CCMP][ESS]\tnet%s\n' "$1" > "$T/wpa/scan"
}

lose() {
	disassociate_ap_missing
	rm -f "$T/wpa/id"
}

sent() {
	sed -n 's/^wpa_cli set_network \([0-9]*\) scan_ssid \([01]\)$/\1:\2/p' "$T/calls" | tr '\n' ' ' | sed 's/ $//'
}

forget_calls() {
	: > "$T/calls"
}

off_then_lost() {
	at 600
	forget_calls
	lose
}

got() {
	case " $(sent) " in *" $1 "*) echo yes ;; *) echo no ;; esac
}

names_renumbered() {
	printf '3\tnet0\tany\t\n4\tnet1\tany\t\n5\tnet2\tany\t\n' > "$T/wpa/$1"
}

quick_case() {
	names_case "$1" "$2" "$3" "$4"
	sed '/scan_ssid=/d' "$T/run/wpa_supplicant.conf" > "$T/bare"
	mv "$T/bare" "$T/run/wpa_supplicant.conf"
	quick_record "$2" "$3"
	quick_join 0
}

quick_record() {
	cfg_sum=$(cksum < "$T/run/wpa_supplicant.conf")
	quick=-0 generation=${generation:-50000} write_record "$1" "$2"
}

quick_join() {
	join "$1"
	awk -F '\t' -v id="$1" 'BEGIN { OFS="\t" } { $4 = ($1 == id ? "[CURRENT]" : ""); print }' "$T/wpa/networks" > "$T/current"
	mv "$T/current" "$T/wpa/networks"
	awk -F '\t' -v id="$1" '$1 == id {print $2}' "$T/wpa/networks" > "$T/wpa/ssid"
	echo "${2:-0}" > "$T/wpa/flag"
}

quick_loss() {
	lose
	sed 's/\[CURRENT\]//g' "$T/wpa/networks" > "$T/lost"
	mv "$T/lost" "$T/wpa/networks"
}

for cleanup in alternating switching steady fast shifted held restarted refused; do
	quick_case "quick-cleanup-$cleanup" 3 "0 1 2" 3
	at 585
	quick_loss
	run_until 600 720 15
	check "B and C start on" "$(sent)" "1:1 2:1"
	forget_calls
	touch "$T/run/recover-hold"
	quick_join 2 1
	at 735
	check "the held check reads only status" "$(grep '^wpa_cli ' "$T/calls")" "wpa_cli status"
	rm "$T/run/recover-hold"
	forget_calls
	[ "$cleanup" = fast ] || touch "$T/wpa/slow_list"
	case "$cleanup" in
	switching) touch "$T/wpa/slow_get"; quick_join 0 ;;
	steady) quick_join 0 ;;
	refused) echo FAIL > "$T/wpa/set_1"; quick_loss ;;
	*) quick_loss ;;
	esac
	at 775
	if [ "$cleanup" = fast ]; then
		check "fast cleanup finishes in one check" "$(sent)" "1:0 2:0"
	else
		check "a slow list still allows one write" "$(sent)" "1:0"
	fi
	case "$cleanup" in
	shifted)
		printf '3\tnet0\tany\t\n4\tnet1\tany\t\n' > "$T/wpa/networks"
		at 815
		check "a partial list does not authorize either mapping" "$(sent)" "1:0"
		names_renumbered networks
		quick_join 3
		at 855
		quick_loss
		at 895
		check "a new offset starts over with only new ids" "$(sent)" "1:0 4:0 5:0"
		;;
	restarted)
		mkdir -p "$T/proc/101"
		echo wpa_supplicant > "$T/proc/101/comm"
		echo 101 > "$T/run/wpa_supplicant.pid"
		at 815
		at 855
		check "a new supplicant restarts the pass" "$(sent)" "1:0 1:0 2:0"
		;;
	held)
		forget_calls
		touch "$T/run/recover-hold"
		quick_join 1
		at 815
		check "a second hold only reads status" "$(grep '^wpa_cli ' "$T/calls")" "wpa_cli status"
		rm "$T/run/recover-hold"
		quick_loss
		at 855
		check "cleanup resumes with C" "$(sent)" "2:0"
		;;
	refused)
		rm "$T/wpa/set_1"
		quick_join 0
		at 815
		check "a refusal does not block C" "$(sent)" "1:0 2:0"
		check "a failed pass stays pending" "$(state_value names_pending)" 1
		quick_loss
		at 855
		quick_join 0
		at 895
		check "both are retried in the next pass" "$(sent)" "1:0 2:0 1:0 2:0"
		;;
	*)
		if [ "$cleanup" = switching ]; then quick_join 1; else quick_join 0; fi
		at 815
		check "two valid checks finish cleanup" "$(sent)" "1:0 2:0"
		check "both searches are off" "$(cat "$T/wpa/live_1" "$T/wpa/live_2" | tr -d '\n')" "00"
		;;
	esac
	[ "$cleanup" = fast ] || check "cleanup needs no flag read" "$(count '^wpa_cli get_network')" 0
	check "cleanup finished" "$(state_value names_pending)" 0
	if [ "$cleanup" = switching ]; then
		forget_calls
		quick_loss
		run_until 855 975 40
		check "B seen during cleanup and C seen under hold stay excluded" "$(got 1:1) $(got 2:1)" "no no"
	fi
	common_checks
done

quick_case quick-visible-under-hold 3 "0 1 2" 3
at 600
touch "$T/run/recover-hold"
quick_join 1
at 615
quick_loss
at 630
check "a hold never changes a search flag" "$(sent)" ""
rm "$T/run/recover-hold"
run_until 645 750 15
check "the held loss does not advance the delay" "$(sent)" ""
at 765
check "a visible network seen only under hold stays private" "$(sent)" "2:1"
common_checks

quick_case quick-start-again 2 "0 1" 2
at 600
quick_loss
run_until 615 735 15
check "the first outage reaches the threshold" "$(sent)" "1:1"
forget_calls
rm "$T/run/names"
mkdir -p "$T/proc/101"
echo wpa_supplicant > "$T/proc/101/comm"
echo 101 > "$T/run/wpa_supplicant.pid"
quick_join 0
generation=74500 quick_record 2 "0 1"
quick_loss
at 750
check "a fresh quick start resets the loss clock" "$(state_value lost_for)" 0
check "a fresh quick start forgets the earlier search" "$(state_value names_active)" 0
check "no immediate search on the next outage" "$(sent)" ""
run_until 765 855 15
check "no search up to 105 seconds after the new loss" "$(sent)" ""
forget_calls
at 870
check "the new outage must earn its own 120 seconds" "$(sent)" "1:1"
common_checks

quick_case quick-start-fallback 2 "0 1 2 3" 4
at 600
quick_loss
echo SILENT > "$T/wpa/set_1"
run_until 615 735 15
check "the old pass was interrupted" "$(state_value names_done)" "-1"
rm "$T/wpa/set_1"
forget_calls
generation=74500 quick_record 2 "0 1 2 3"
quick_join 2
at 750
check "a new start forgets partial progress" "$(state_value names_done) $(state_value names_failed)" " "
check "fallback does not revive the old search" "$(sent)" ""
quick_loss
run_until 765 870 15
check "still no search after 105 seconds" "$(sent)" ""
at 885
check "only unseen profiles after a fresh delay" "$(sent)" "1:1 3:1"
common_checks

quick_case quick-visible-across-starts 4 "0 1 2 3" 4
quick_loss
at 600
quick_join 1
at 615
quick=-2 generation=62500 write_record 4 "0 1 2 3"
quick_loss
run_until 630 750 15
check "both initial positions and the later observation stay private" "$(sent)" "3:1"
common_checks

quick_case quick-visible-new-file 3 "0 1 2" 3
at 600
quick_join 1
at 615
sed 's/net1/changed/' "$T/run/wpa_supplicant.conf" > "$T/change"
mv "$T/change" "$T/run/wpa_supplicant.conf"
sed 's/net1/changed/' "$T/wpa/networks" > "$T/change"
mv "$T/change" "$T/wpa/networks"
generation=62500 quick_record 3 "0 1 2"
quick_loss
run_until 630 750 15
check "a new configuration drops old exclusions" "$(sent)" "1:1 2:1"
common_checks

quick_case quick-visible-new-boundary 3 "0 1 2" 3
at 600
quick_join 1
at 615
generation=62500 quick_record 2 "0 1 2"
quick_loss
run_until 630 750 15
check "a new own count drops old exclusions" "$(sent)" "1:1 2:1"
common_checks

quick_case quick-start-malformed 2 "0 1" 2
quick_loss
sed '/^generation=/d' "$T/run/names" > "$T/bare"
cp "$T/bare" "$T/run/names"
run_until 600 720 15
check "the missing generation was rejected" "$(state_value names_generation)" ""
for token in '' '0' '1x' '-100' '12.3' '001' '100000000000000' '123='; do
	{ cat "$T/bare"; echo "generation=$token"; } > "$T/run/names"
	at 735
	check "reject generation '$token'" "$(state_value names_generation)" ""
done
check "missing or malformed generations cannot enable a name" "$(sent)" ""
common_checks

quick_case quick-hold-escaped 3 "0 1 2" 3
sed 's/"net1"/615c62/;s/"net2"/"ab"/' "$T/run/wpa_supplicant.conf" > "$T/escaped"
mv "$T/escaped" "$T/run/wpa_supplicant.conf"
printf '%s\n' '0	net0	any	' '1	a\\b	any	' '2	ab	any	' > "$T/wpa/networks"
quick_record 3 "0 1 2"
quick_join 1
touch "$T/run/recover-hold"
at 600
check "the first held check only reads status" "$(grep '^wpa_cli ' "$T/calls")" "wpa_cli status"
rm "$T/run/recover-hold"
quick_loss
run_until 615 735 15
check "the initial and escaped names stay private" "$(sent)" "2:1"
common_checks

quick_case quick-hold-mid-list 3 "0 1 2" 3
quick_loss
run_until 600 720 15
forget_calls
quick_join 1 1
touch "$T/wpa/hold_list"
at 735
check "a hold arriving during list prevents a flag read or write" "$(count '^wpa_cli get_network') $(sent)" "0 "
rm -f "$T/run/recover-hold" "$T/wpa/hold_list"
quick_loss
at 750
check "the connection seen during the list is protected" "$(got 1:0) $(got 2:1)" "yes no"
forget_calls
run_until 765 870 15
check "it stays excluded during a new loss" "$(got 1:1) $(got 2:1)" "no yes"
common_checks

quick_case quick-hold-long-mismatch 3 "0 1 2" 3
quick_loss
run_until 600 720 15
forget_calls
touch "$T/run/recover-hold"
quick_join 1 1
at 735
rm "$T/run/recover-hold"
quick_loss
touch "$T/wpa/list_fails"
run_until 750 885 15
check "no changes during a long mismatch" "$(sent)" ""
rm "$T/wpa/list_fails"
quick_join 1 1
at 900
check "the pending shutdown outlasts the loss window" "$(got 1:0) $(got 2:1)" "yes no"
common_checks

for after_hold in lost connected; do
	quick_case "quick-hold-active-$after_hold" 2 "0 1 2 3" 4
	sed 's/net3/net1/' "$T/run/wpa_supplicant.conf" > "$T/same"
	mv "$T/same" "$T/run/wpa_supplicant.conf"
	sed 's/net3/net1/' "$T/wpa/networks" > "$T/same"
	mv "$T/same" "$T/wpa/networks"
	quick_record 2 "0 1 2 3"
	quick_loss
	run_until 600 720 15
	check "both hidden copies start on" "$(sent)" "1:1 2:1 3:1"
	forget_calls
	touch "$T/run/recover-hold"
	quick_join 1 1
	at 735
	check "only the ordinary status is read while held" "$(grep '^wpa_cli ' "$T/calls")" "wpa_cli status"
	check "no name is saved or logged" "$(grep -c net1 "$T/run/recover.state" "$T/run/recover.log" | cut -d: -f2 | sort -u)" 0
	rm "$T/run/recover-hold"
	[ "$after_hold" != lost ] || quick_loss
	touch "$T/wpa/list_fails"
	at 750
	check "invalid mapping defers every change" "$(sent)" ""
	rm "$T/wpa/list_fails"
	at 765
	check "the first valid check disables both copies without enabling anything" "$(got 1:0) $(got 3:0) $(got 2:1)" "yes yes no"
	forget_calls
	quick_loss
	run_until 780 855 15
	check "no early search for another name" "$(sent)" ""
	run_until 870 900 15
	check "only the other name comes back" "$(got 1:1) $(got 2:1) $(got 3:1)" "no yes no"
	common_checks
done

for unclear in missing empty multiple unknown; do
	quick_case "quick-hold-$unclear" 3 "0 1 2 3" 4
	quick_loss
	echo SILENT > "$T/wpa/set_1"
	run_until 600 720 15
	rm "$T/wpa/set_1"
	forget_calls
	touch "$T/run/recover-hold"
	quick_join 1
	case "$unclear" in
	missing) touch "$T/wpa/no_ssid" ;;
	empty) : > "$T/wpa/ssid" ;;
	multiple) printf 'net1\nssid=net2\n' > "$T/wpa/ssid" ;;
	unknown) echo other > "$T/wpa/ssid" ;;
	esac
	at 735
	check "no new requests for ambiguous status" "$(grep '^wpa_cli ' "$T/calls")" "wpa_cli status"
	check "an association resets the clock and its previous sample" "$(state_value lost_for) $(state_value lost_last)" "0 -1"
	rm -f "$T/run/recover-hold" "$T/wpa/no_ssid"
	quick_join 3
	at 750
	quick_loss
	run_until 765 870 15
	check "no old pass or fallback search before the new threshold" "$(got 1:1) $(got 2:1)" "no no"
	forget_calls
	at 885
	check "the id alone excludes nothing and the initial name is still protected" "$(got 0:1) $(got 1:1) $(got 2:1)" "no yes yes"
	common_checks
done

quick_case quick-alone 1 0 1
at 570
at 585
check "one known network needs no extra reads" "$(count '^wpa_cli get_network') $(count '^wpa_cli list_networks')" "0 0"
quick_loss
run_until 600 900 15
check "no name after losing the first network before the first check" "$(sent)" ""
common_checks

for own_count in 1 2; do
	quick_case "quick-move-$own_count" "$own_count" "0 1" 2
	at 600
	quick_loss
	run_until 615 720 15
	check "no name before 120 seconds" "$(sent)" ""
	at 735
	check "only the other name after 120 seconds" "$(sent)" "1:1"
	quick_join 1 1
	at 750
	check "the hidden name stays on, the visible one stays off" "$(got 0:1) $(got 1:0)" "no no"
	forget_calls
	quick_join 0
	at 765
	check "the other name is turned off on return" "$(sent)" "1:0"
	common_checks
done

quick_case quick-many 3 "0 1 2" 3
at 600
quick_join 1
at 615
quick_loss
run_until 630 690 15
quick_join 0
at 705
check "a short outage asks for no name" "$(sent)" ""
quick_loss
run_until 720 840 15
check "both visible names survive a service restart and a later loss" "$(sent)" "2:1"
common_checks

quick_case quick-duplicate 2 "0 1 2" 3
sed 's/"net2"/6e657430/' "$T/run/wpa_supplicant.conf" > "$T/same"
mv "$T/same" "$T/run/wpa_supplicant.conf"
sed 's/net2/net0/' "$T/wpa/networks" > "$T/same"
mv "$T/same" "$T/wpa/networks"
quick_record 2 "0 1 2"
at 600
quick_loss
run_until 615 735 15
check "a hex fallback copy of a visible name stays off" "$(sent)" "1:1"
common_checks

quick_case quick-explicit 4 "2 3" 4
awk '/ssid="net0"/ {print "scan_ssid=0"} /ssid="net1"/ {print "scan_ssid=1"} {print}' "$T/run/wpa_supplicant.conf" > "$T/user"
mv "$T/user" "$T/run/wpa_supplicant.conf"
quick_record 4 "2 3"
at 600
quick_loss
run_until 615 735 15
check "both user choices stay untouched" "$(sent)" "2:1 3:1"
common_checks

quick_case quick-supplicant-restart 2 "0 1" 2
at 600
quick_loss
run_until 615 735 15
forget_calls
mkdir -p "$T/proc/101"
echo wpa_supplicant > "$T/proc/101/comm"
echo 101 > "$T/run/wpa_supplicant.pid"
at 750
check "a restart during loss restores only the hidden search" "$(sent)" "1:1"
common_checks

quick_case quick-reload 3 "0 1 2" 3
at 600
quick_loss
run_until 615 720 15
echo SILENT > "$T/wpa/set_1"
at 735
rm "$T/wpa/set_1"
forget_calls
names_renumbered networks
: > "$T/run/improv-renew"
at 750
check "a shift restarts an unfinished pass at the new ids" "$(sent)" "4:1 5:1"
forget_calls
printf '6\tnet0\tany\t\n7\tnet1\tany\t\n8\tnet2\tany\t\n' > "$T/wpa/networks"
at 765
check "a second reload applies the next offset" "$(sent)" "7:1 8:1"
forget_calls
quick_join 6
at 780
check "the return turns off both shifted names" "$(sent)" "7:0 8:0"
common_checks

quick_case quick-improv-replaced 2 "0 1" 2
at 600
quick_loss
run_until 615 720 15
forget_calls
write_conf "$OTHER"
cfg_sum=$(cksum < "$T/run/wpa_supplicant.conf")
at 735
check "a new profile invalidates the old record" "$(sent)" ""
common_checks

quick_case quick-mismatch 2 "0 1" 2
at 600
quick_loss
run_until 615 720 15
for rows in '0 net0' '0 net0 2 net1' '0 net0 1 changed' '0 net0 1 net1 2 trial'; do
	printf '%s\t%s\tany\t\n' $rows > "$T/wpa/networks"
	at 735
done
printf '0\tnet0\tany\t[CURRENT]\n1\tnet1\tany\t\n' > "$T/wpa/networks"
at 750
printf '0\tnet0\tany\t\n1\tnet1\tany\t[DISABLED]\n' > "$T/wpa/networks"
at 765
check "incomplete, changed and inconsistent lists enable nothing" "$(sent)" ""
printf '0\tnet0\tany\t\n1\tnet1\tany\t\n' > "$T/wpa/networks"
at 780
check "a complete matching list is tried again" "$(sent)" "1:1"
common_checks

quick_case quick-user-named 3 "1 2" 3
awk '/ssid="net0"/ {print "scan_ssid=1"} {print}' "$T/run/wpa_supplicant.conf" > "$T/user"
mv "$T/user" "$T/run/wpa_supplicant.conf"
quick_record 3 "1 2"
quick_join 0 1
at 600
quick_loss
run_until 615 735 15
check "the first explicit name is left alone" "$(sent)" "1:1 2:1"
common_checks

quick_case quick-fallback 3 "0 1 2 3" 4
at 600
quick_join 3
at 615
check "a visible fallback does not start an early search" "$(sent)" ""
quick_loss
run_until 630 750 15
check "only the two unknown names come on" "$(sent)" "1:1 2:1"
quick_join 1 1
at 765
check "the second hidden name goes off" "$(got 2:0)" yes
forget_calls
quick_join 3
at 780
check "on fallback only unobserved own names come back" "$(sent)" "1:1 2:1"
common_checks

quick_case quick-unknown 2 "0 1" 2
sed 's/^quick=.*/quick=unknown/' "$T/run/names" > "$T/bad"
mv "$T/bad" "$T/run/names"
quick_loss
run_until 600 735 15
check "an unknown record is ignored" "$(sent)" ""
common_checks

quick_case quick-no-current 2 "0 1" 2
quick_loss
run_until 600 720 15
forget_calls
join 0
at 735
check "a missing current row defers the change" "$(sent)" ""
quick_join 0
at 750
check "the change is retried when the current row agrees" "$(sent)" "1:0"
common_checks

quick_case quick-list-lost 3 "0 1 2" 3
at 600
quick_join 1
touch "$T/wpa/list_fails"
at 615
rm "$T/wpa/list_fails"
quick_loss
run_until 630 750 15
check "a failed list cannot erase a visible connection" "$(sent)" "2:1"
common_checks

quick_case quick-flag-lost 3 "0 1 2" 3
at 600
quick_join 1
echo FAIL > "$T/wpa/flag"
at 615
quick_loss
run_until 630 750 15
check "an unknown search flag does not justify probing that network" "$(sent)" "2:1"
common_checks

quick_case quick-mixed-duplicates 2 "0 1" 3
sed '/"net2"/c\
ssid="net1"\
scan_ssid=0' "$T/run/wpa_supplicant.conf" > "$T/mixed"
mv "$T/mixed" "$T/run/wpa_supplicant.conf"
quick_record 2 "0 1"
quick_loss
printf '3\tnet0\tany\t\n4\tnet1\tany\t\n5\tnet1\tany\t\n' > "$T/wpa/networks"
run_until 600 720 15
check "a duplicate with a different choice makes the mapping ambiguous" "$(sent)" ""
common_checks

quick_case quick-late-duplicate 2 "0 1 2 3" 4
sed 's/net3/net1/' "$T/run/wpa_supplicant.conf" > "$T/same"
mv "$T/same" "$T/run/wpa_supplicant.conf"
sed 's/net3/net1/' "$T/wpa/networks" > "$T/same"
mv "$T/same" "$T/wpa/networks"
quick_record 2 "0 1 2 3"
at 600
quick_loss
run_until 615 735 15
quick_join 2 1
at 750
check "on fallback the own copy is on and the other fallback copy off" "$(cat "$T/wpa/live_1") $(cat "$T/wpa/live_3")" "1 0"
quick_join 3 0
at 765
check "a newly visible fallback copy turns the own copy off" "$(cat "$T/wpa/live_1")" 0
forget_calls
quick_loss
run_until 780 900 15
check "the next search skips both copies" "$(got 1:1) $(got 2:1) $(got 3:1)" "no yes no"
common_checks

quick_case quick-offset 3 "0 1 2" 3
at 600
quick_join 2
at 615
printf '1\tnet0\tany\t\n2\tnet1\tany\t[CURRENT]\n3\tnet2\tany\t\n' > "$T/wpa/networks"
echo net1 > "$T/wpa/ssid"
at 630
quick_loss
run_until 645 765 15
check "a reused current id at another offset does not hide a new visible join" "$(sent)" ""
common_checks

quick_case quick-interrupted 3 "0 1 2" 3
at 600
quick_loss
run_until 615 735 15
forget_calls
names_renumbered renumbered
: > "$T/run/improv-restore"
at 750
rm -f "$T/wpa/id"
at 765
check "interrupted Improv restores the search at the shifted positions" "$(sent)" "4:1 5:1"
printf '0\tnet0\tany\t\n1\tnet1\tany\t\n2\tnet2\tany\t\n' > "$T/wpa/networks"
at 780
check "a lower offset is applied even with renewal pending" "$(sent)" "4:1 5:1 1:1 2:1"
common_checks 1

quick_case quick-bad-flags 2 "0 1" 2
quick_loss
printf '0\tnet0\tany\t\n1\tnet1\tany\t[CUR' > "$T/wpa/networks"
run_until 600 720 15
check "a partial final flag is rejected" "$(sent)" ""
printf '0\tnet0\tany\t\n1\tnet1\tany\t\n' > "$T/wpa/networks"
at 735
forget_calls
quick_join 0
echo net1 > "$T/wpa/ssid"
at 750
check "status and current must name the same network" "$(sent)" ""
common_checks

quick_case quick-hidden-flag-timeout 3 "0 1 2" 3
quick_loss
run_until 600 720 15
quick_join 1 1
echo FAIL > "$T/wpa/flag"
at 735
echo 1 > "$T/wpa/flag"
at 750
quick_join 0
at 765
check "a lost flag reply cannot leave a hidden name enabled after return" "$(cat "$T/wpa/live_1") $(cat "$T/wpa/live_2")" "0 0"
common_checks

quick_case quick-persistent-flag-failure 3 "0 1 2" 3
quick_loss
run_until 600 720 15
quick_join 0
echo FAIL > "$T/wpa/flag"
touch "$T/wpa/slow_list"
run_until 735 780 15
check "a persistent flag failure does not block narrowing" "$(cat "$T/wpa/live_1") $(cat "$T/wpa/live_2")" "0 0"
common_checks

quick_case quick-id-unavailable 3 "0 1 2" 3
at 600
quick_join 1
rm "$T/wpa/id"
at 615
quick_loss
run_until 630 750 15
check "a connection without an id protects the observed name" "$(sent)" "2:1"
common_checks

quick_case quick-intermittent 3 "0 1 2" 3
quick_loss
echo SILENT > "$T/wpa/set_1"
run_until 600 720 15
touch "$T/wpa/list_fails"
at 735
rm "$T/wpa/list_fails"
at 750
check "a failed list between two valid checks preserves progress" "$(sent)" "1:1 2:1"
common_checks

names_case names-own-network 3 "0 1 2"
at 600
check "the other names are turned off" "$(sent)" "1:0 2:0"
forget_calls
run_until 615 690 15
check "nothing more while the network stays" "$(sent)" ""
common_checks

names_case names-fallback-then-own 2 "0 1 2 3" 4
join 2
at 600
check "on a fallback network the own names stay" "$(sent)" "0:1 1:1 3:0"
forget_calls
join 1
at 615
check "the move to an own network turns off the rest" "$(sent)" "0:0 2:0 3:0"
common_checks

names_case names-own-to-fallback 2 "0 1 2 3" 4
at 600
check "on an own network the others are turned off" "$(sent)" "1:0 2:0 3:0"
forget_calls
join 2
at 615
check "a move to a fallback network turns the own names on again" "$(sent)" "0:1 1:1 3:0"
common_checks

names_case names-slow-off 3 "0 1 2 3" 4
touch "$T/wpa/slow_set"
at 600
check "a step ends when its time is used up" "$(sent)" "1:0 2:0"
forget_calls
at 630
check "the next check sends the rest" "$(sent)" "3:0"
forget_calls
run_until 645 675 15
check "then nothing more is sent" "$(sent)" ""
common_checks

names_case names-slow-return 3 "0 1 2 3" 4
off_then_lost
touch "$T/wpa/slow_set"
run_until 615 735 15
check "a slow return ends when its time is used up" "$(sent)" "0:1 1:1"
forget_calls
at 750
check "the next check returns the rest" "$(sent)" "2:1 3:1"
common_checks

names_case names-no-checksum 3 "0 1 2"
supervise
printf 'sum=\nown=3\nids=0 1 2\n' > "$T/run/names"
printf '#!/bin/sh\nexit 1\n' > "$T/bin/sha256sum"
chmod +x "$T/bin/sha256sum"
run_until 600 660 15
check "without a checksum no record is used" "$(sent)" ""
common_checks

names_case names-return-after-the-loss 3 "0 1 2"
off_then_lost
run_until 615 720 15
check "nothing before 120 s of loss" "$(sent)" ""
at 735
check "every name is back after 120 s" "$(sent)" "0:1 1:1 2:1"
forget_calls
run_until 750 900 15
check "the names are turned on once" "$(sent)" ""
join 1
at 915
check "the next connection turns the others off again" "$(sent)" "0:0 2:0"
common_checks

names_case names-short-loss 3 "0 1 2"
off_then_lost
run_until 615 675 15
join 0
at 690
lose
run_until 705 810 15
check "a connection starts the 120 s again" "$(sent)" ""
common_checks

names_case names-silence-during-the-loss 3 "0 1 2"
off_then_lost
run_until 615 660 15
touch "$T/wpa/status_silent"
run_until 675 900 15
check "silence turns nothing on" "$(sent)" ""
rm "$T/wpa/status_silent"
run_until 915 975 15
check "the time before the silence is kept and the silent time is not counted" "$(sent)" ""
at 990
check "the names are back after 120 s of answered loss" "$(sent)" "0:1 1:1 2:1"
common_checks

names_case names-gap-between-checks 3 "0 1 2"
off_then_lost
at 615
at 900
run_until 915 990 15
check "a gap without checks is not counted" "$(sent)" ""
common_checks

names_case names-hold-during-the-loss 3 "0 1 2"
off_then_lost
run_until 615 660 15
touch "$T/run/recover-hold"
run_until 675 900 15
check "nothing changes under the hold" "$(sent)" ""
rm "$T/run/recover-hold"
run_until 915 975 15
check "the time under the hold is not counted" "$(sent)" ""
at 990
check "the names are back after the hold" "$(sent)" "0:1 1:1 2:1"
common_checks

CASE=names-lock-busy-during-the-loss
setup
supervise
NAMES_CASE='^wpa_cli set_network [0-9]+ scan_ssid [01]$'
networks_of 3
write_record 3 "0 1 2"
join 0
off_then_lost
run_until 615 660 15
exec 7>> "$T/run/recover.lock"
flock -n 7
run_until 675 705 15
check "nothing changes while the lock is busy" "$(sent)" ""
flock -u 7
exec 7>&-
run_until 720 780 15
check "the time of a busy lock is not counted" "$(sent)" ""
at 795
check "the names are back once the lock is free" "$(sent)" "0:1 1:1 2:1"
common_checks

names_case names-refused 3 "0 1 2"
echo FAIL > "$T/wpa/set_1"
at 600
check "a refusal goes on with the next id" "$(sent)" "1:0 2:0"
forget_calls
rm "$T/wpa/set_1"
at 615
check "it is repeated at the next check" "$(sent)" "1:0 2:0"
forget_calls
at 630
check "nothing more after a pass without a failure" "$(sent)" ""
common_checks

names_case names-silent-set 3 "0 1 2"
echo SILENT > "$T/wpa/set_1"
at 600
check "a silent request ends the step" "$(sent)" "1:0"
forget_calls
rm "$T/wpa/set_1"
at 615
check "the ids not tried yet come after a silence" "$(sent)" "2:0"
forget_calls
at 630
check "a pass with a silence starts over" "$(sent)" "1:0 2:0"
common_checks

names_case names-half-done-then-lost 3 "0 1 2"
echo FAIL > "$T/wpa/set_2"
off_then_lost
rm "$T/wpa/set_2"
run_until 615 735 15
check "names turned off only in part are turned on again" "$(sent)" "0:1 1:1 2:1"
common_checks

turns_case() {
	names_case "$1" "$2" "$3" "$4"
}

return_case() {
	turns_case "$1" 3 "0 1 2" 3
	off_then_lost
}

returned() {
	run_until 615 780 15
	check "network 2 is asked for within four checks after 120 s" "$(got 2:1)" yes
}

narrow_case() {
	turns_case "$1" "$2" "$3" "$2"
}

narrowed() {
	run_until 600 645 15
	check "network $1 is turned off within four checks" "$(got "$1:0")" yes
}

return_case turns-on-1a-refused
echo FAIL > "$T/wpa/set_1"
returned
common_checks

return_case turns-on-1b-slow-list
touch "$T/wpa/slow_list"
returned
common_checks

return_case turns-on-1c-standing-renew
: > "$T/run/improv-renew"
touch "$T/wpa/slow_set"
returned
common_checks

return_case turns-on-first-refused
echo FAIL > "$T/wpa/set_0"
returned
common_checks

return_case turns-on-two-refused
echo FAIL > "$T/wpa/set_0"
echo FAIL > "$T/wpa/set_1"
returned
common_checks

return_case turns-on-silent
echo SILENT > "$T/wpa/set_1"
returned
common_checks

return_case turns-on-silent-10-s
echo SLOWSILENT > "$T/wpa/set_1"
returned
common_checks

return_case turns-on-missing-row
printf '0\tnet0\tany\t\n2\tnet2\tany\t\n' > "$T/wpa/networks"
returned
forget_calls
at 795
check "a pass with a skipped id starts over" "$(sent)" "0:1 2:1"
common_checks

return_case turns-on-reused-id
printf '0\tnet0\tany\t\n1\tstranger\tany\t\n2\tnet2\tany\t\n' > "$T/wpa/networks"
returned
check "a row with another network name is left alone" "$(got 1:1)" no
common_checks

return_case turns-on-cut-list
printf '0\tnet0\tany\t\n1\tnet1\tany\t\n2\tne' > "$T/wpa/networks"
run_until 615 780 15
check "the complete rows of a cut list are asked for" "$(got 0:1) $(got 1:1) $(got 2:1)" "yes yes no"
common_checks

return_case turns-on-incomplete-row
printf '0\tnet0\tany\t\n1\tnet1\tany\t\n2\tnet2\n' > "$T/wpa/networks"
run_until 615 780 15
check "a row without all its fields is left alone" "$(got 0:1) $(got 1:1) $(got 2:1)" "yes yes no"
common_checks

return_case turns-on-changed-flags
printf '0\tnet0\tany\t[DISABLED]\n1\tnet1\tany\t[TEMP-DISABLED]\n2\tnet2\tany\t\n' > "$T/wpa/networks"
returned
common_checks

turns_case turns-on-escaped-names 3 "0 1 2" 3
{
	printf '%s\n' "$CTRL_LINE"
	for ssid in '"a\b"' 22616222 c3a9; do
		printf 'network={\n\tssid=%s\n\tpsk="example-passphrase"\n\tscan_ssid=1\n}\n' "$ssid"
	done
} > "$T/run/wpa_supplicant.conf"
cfg_sum=$(cksum < "$T/run/wpa_supplicant.conf")
printf '%s\n' '0	a\\b	any	' '1	\"ab\"	any	' '2	\xc3\xa9	any	' > "$T/wpa/networks"
write_record 3 "0 1 2"
off_then_lost
run_until 615 780 15
check "quoted, hex and escaped names are all asked for" "$(got 0:1) $(got 1:1) $(got 2:1)" "yes yes yes"
common_checks

return_case turns-on-refused-once-a-check
echo FAIL > "$T/wpa/set_1"
run_until 615 720 15
forget_calls
run_until 735 795 15
check "a refused id is tried at most once in a check" "$(sent | tr ' ' '\n' | grep -cx 1:1)" 5
common_checks

narrow_case turns-off-1a-refused 3 "0 1 2"
echo FAIL > "$T/wpa/set_1"
narrowed 2
common_checks

narrow_case turns-off-1b-slow-list 3 "0 1 2"
touch "$T/wpa/slow_list"
narrowed 2
common_checks

narrow_case turns-off-1c-standing-renew 4 "0 1 2 3"
fail_signal USR1
: > "$T/run/improv-renew"
touch "$T/wpa/slow_set"
narrowed 3
common_checks

narrow_case turns-off-two-refused 4 "0 1 2 3"
echo FAIL > "$T/wpa/set_1"
echo FAIL > "$T/wpa/set_2"
narrowed 3
common_checks

narrow_case turns-off-silent 3 "0 1 2"
echo SILENT > "$T/wpa/set_1"
narrowed 2
common_checks

narrow_case turns-off-silent-10-s 3 "0 1 2"
echo SLOWSILENT > "$T/wpa/set_1"
narrowed 2
common_checks

turns_case turns-own-to-fallback-slow 2 "0 1 2 3 4" 5
at 600
forget_calls
touch "$T/wpa/slow_set"
join 2
run_until 615 645 15
check "both own names on and both others off" "$(got 0:1) $(got 1:1) $(got 3:0) $(got 4:0)" "yes yes yes yes"
common_checks

turns_case turns-own-to-fallback-slow-list 2 "0 1 2 3 4" 5
at 600
forget_calls
touch "$T/wpa/slow_list"
join 2
run_until 615 675 15
check "both own names on and both others off" "$(got 0:1) $(got 1:1) $(got 3:0) $(got 4:0)" "yes yes yes yes"
common_checks

turns_case turns-bad-id-in-mine 2 "0 1 2 3 4" 5
at 600
forget_calls
echo SLOWSILENT > "$T/wpa/set_0"
join 2
run_until 615 660 15
check "a silent own id does not keep the rest from their turn" "$(got 1:1) $(got 3:0) $(got 4:0)" "yes yes yes"
common_checks

turns_case turns-bad-id-in-others 2 "0 1 2 3 4" 5
at 600
forget_calls
echo SLOWSILENT > "$T/wpa/set_3"
join 2
run_until 615 660 15
check "a silent other id does not keep the rest from their turn" "$(got 0:1) $(got 1:1) $(got 4:0)" "yes yes yes"
common_checks

turns_case turns-one-request-for-both-lists 1 "0 1 2 3" 4
join 2
touch "$T/wpa/slow_list"
at 600
check "one request for both lists when the list used up the time" "$(sent)" "0:1"
common_checks

turns_case turns-one-request-per-check 2 "0 1 2 3 4" 5
at 600
forget_calls
touch "$T/wpa/slow_list"
join 2
at 615
check "one request when the list used up the time" "$(sent)" "0:1"
common_checks

narrow_case turns-new-goal 4 "0 1 2 3"
echo FAIL > "$T/wpa/set_1"
touch "$T/wpa/slow_set"
at 600
forget_calls
rm "$T/wpa/set_1" "$T/wpa/slow_set"
join 1
at 615
check "a new network starts its own pass" "$(sent)" "0:0 2:0 3:0"
forget_calls
run_until 630 660 15
check "the failure of the old pass is dropped with it" "$(sent)" ""
common_checks

turns_case turns-shifted-ids-cost-nothing 3 "0 1 2" 3
off_then_lost
printf '3\tnet0\tany\t\n4\tnet1\tany\t\n5\tnet2\tany\t\n' > "$T/wpa/networks"
run_until 615 780 15
check "renumbered networks get no request" "$(sent)" ""
common_checks

names_case names-return-half-done 3 "0 1 2"
off_then_lost
echo FAIL > "$T/wpa/set_2"
run_until 615 735 15
forget_calls
rm "$T/wpa/set_2"
join 0
at 750
check "names turned on only in part are turned off again on the same network" "$(sent)" "1:0 2:0"
common_checks

names_case names-return-saved-first 3 "0 1 2"
off_then_lost
: > "$T/wpa/watch"
run_until 615 735 15
check "the unfinished return is saved before the first request" "$(head -n 1 "$T/wpa/seen_for")" unsure
common_checks

names_case names-ssid-backslash 3 "0 1 2"
printf '%s\n' 'x\nid=9' > "$T/wpa/ssid"
at 600
check "a backslash in the network name does not change the id" "$(sent)" "1:0 2:0"
common_checks

names_case names-refused-on-return 3 "0 1 2"
off_then_lost
echo FAIL > "$T/wpa/set_1"
run_until 615 735 15
forget_calls
rm "$T/wpa/set_1"
at 750
check "a refused return is repeated" "$(sent)" "0:1 1:1 2:1"
common_checks

names_case names-list-differs 3 "0 1 2"
printf '0\tnet0\tany\t\n1\tother\tany\t\n2\tnet2\tany\t\n' > "$T/wpa/networks"
run_until 600 660 15
check "no name is turned off while the list differs from the file" "$(sent)" ""
common_checks

names_case names-ids-shifted 3 "0 1 2"
printf '0\tnet0\tany\t\n2\tnet1\tany\t\n3\tnet2\tany\t\n' > "$T/wpa/networks"
run_until 600 660 15
check "no name is turned off when the ids are not the blocks" "$(sent)" ""
lose
run_until 675 900 15
check "only an id that still has its name is turned on" "$(sent | tr ' ' '\n' | sort -u)" "0:1"
common_checks

names_case names-return-with-changed-flags 3 "0 1 2"
off_then_lost
printf '0\tnet0\tany\t[DISABLED]\n1\tnet1\tany\t\n2\tnet2\tany\t\n' > "$T/wpa/networks"
run_until 615 735 15
check "the return needs only the same file and ids" "$(sent)" "0:1 1:1 2:1"
common_checks

names_case names-replaced-file 3 "0 1 2"
off_then_lost
printf '# replaced\n' >> "$T/run/wpa_supplicant.conf"
cfg_sum=$(cksum < "$T/run/wpa_supplicant.conf")
run_until 615 900 15
check "a replaced file ends the use of the record" "$(sent)" ""
common_checks

names_case names-supplicant-restarted 3 "0 1 2"
at 600
forget_calls
mkdir -p "$T/proc/101"
echo wpa_supplicant > "$T/proc/101/comm"
echo 101 > "$T/run/wpa_supplicant.pid"
at 615
check "a restarted wpa_supplicant gets the names off again" "$(sent)" "1:0 2:0"
common_checks

names_case names-own-reconfigure 3 "0 1 2"
at 600
forget_calls
names_renumbered renumbered
: > "$T/run/improv-restore"
at 615
run_until 630 660 15
check "after its own RECONFIGURE nothing is sent for renumbered networks" "$(sent)" ""
lose
run_until 675 900 15
check "nothing is sent to an old id after its own RECONFIGURE and a loss" "$(sent)" ""
common_checks 1

names_case names-improv-reconfigure 3 "0 1 2"
at 600
forget_calls
names_renumbered networks
echo 3 > "$T/wpa/id"
: > "$T/run/improv-renew"
run_until 615 660 15
check "after the RECONFIGURE of a failed trial nothing is sent for renumbered networks" "$(sent)" ""
lose
run_until 675 900 15
check "nothing is sent to an old id after a failed trial and a loss" "$(sent)" ""
common_checks

names_case names-during-a-trial 3 "0 1 2" 4
: > "$T/run/improv-restore"
exec 7>> "$T/run/recover.lock"
flock -n 7
join 3
run_until 600 660 15
check "nothing is sent while the trial holds the lock" "$(sent)" ""
flock -u 7
exec 7>&-
rm "$T/run/improv-restore"
join 0
at 675
check "after the failed trial the usual names are turned off" "$(sent)" "1:0 2:0"
common_checks

for marker in improv-restore improv-publish; do
	names_case "names-marker-$marker" 3 "0 1 2"
	: > "$T/run/$marker"
	touch "$T/publish_fails"
	echo FAIL > "$T/wpa/reconfigure_reply"
	run_until 600 660 15
	check "nothing is sent while $marker is there" "$(sent)" ""
	rm -f "$T/run/$marker"
	stop_supervisor
done

names_case names-hold 3 "0 1 2"
touch "$T/run/recover-hold"
run_until 600 660 15
check "the hold leaves the names on" "$(sent)" ""
common_checks

names_case names-observing-only 3 "0 1 2"
rm "$T/proc/1/exe"
: > "$T/proc/1/exe"
run_until 600 660 15
check "without the watchdog marker the names stay on" "$(sent)" ""
common_checks

names_case names-unknown-id 1 "0 1 2"
rm "$T/wpa/id"
run_until 600 660 15
check "nothing is sent for an unknown current network" "$(sent)" ""
common_checks

names_case names-state-not-saved 3 "0 1 2"
fail_saves all
run_until 600 660 15
check "nothing is turned off that could not be remembered" "$(sent)" ""
common_checks

names_case names-users-own-setting 3 "0 2"
at 600
check "a network without a record entry is never touched" "$(sent)" "2:0"
forget_calls
lose
run_until 615 735 15
check "and it is not turned on" "$(sent)" "0:1 2:1"
common_checks

run_outage() {
	off_then_lost
	echo FAIL-BUSY > "$T/wpa/scan_reply"
	run_until 615 2400 15
	grep -vE '^(wpa_cli (set_network|list_networks)|sleep )' "$T/calls" | cksum
	cat "$T/run/recover.log" | cksum
}

names_case names-change-nothing-else 3 "0 1 2"
with_record=$(run_outage)
common_checks
names_case names-change-nothing-else-without-record 3 "0 1 2"
rm -f "$T/run/names"
check "the names change no other request and no log line" "$with_record" "$(run_outage)"
check "without a record nothing is set" "$(sent)" ""
common_checks

fi

echo "$TESTS checks in $CASES cases, $FAILS failed ($SHELL_UNDER_TEST, part $PART)"
echo "$CASES $TESTS $FAILS end" > "$SUM" || exit 1
[ "$FAILS" = 0 ] && [ "$CASES" -gt 0 ]
