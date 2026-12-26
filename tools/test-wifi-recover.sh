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
trap 'rm -rf "$WORK"' EXIT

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
case "\$1" in
status) printf 'bssid=00:11:22:33:44:55\nssid=TestNet-Example\nwpa_state=%s\nip_address=192.0.2.10\naddress=02:00:00:00:00:01\n' "\$(cat "\$T/wpa/state")" ;;
scan_results) printf 'bssid / frequency / signal level / flags / ssid\n'; cat "\$T/wpa/scan" 2> /dev/null ;;
list_networks) printf 'network id / ssid / bssid / flags\n'; cat "\$T/wpa/networks" ;;
scan) cat "\$T/wpa/scan_reply" 2> /dev/null || echo OK ;;
*) echo OK ;;
esac
EOF
	cat > "$WORK/bin/ip" << EOF
#!/bin/sh
echo "ip \$*" >> "\$T/calls"
[ -e "\$T/ip_hang" ] && exec $REAL_SLEEP 60
case "\$*" in
"-4 addr show dev wlan0") [ -e "\$T/ipv4" ] && echo "    inet 192.0.2.10/24 brd 192.0.2.255 scope global wlan0" ;;
"link set wlan0 down") printf 'Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\n' > "\$T/proc/net/route" ;;
"link set wlan0 up")
	if [ -e "\$T/fail_once" ]; then
		rm "\$T/fail_once"
		echo INTERFACE_DISABLED > "\$T/wpa/state"
		exit 1
	fi
	if [ -e "\$T/ap_back" ]; then
		echo COMPLETED > "\$T/wpa/state"
		printf '00:11:22:33:44:55\t2412\t-50\t[WPA2-PSK-CCMP][ESS]\t%s\n' "$SSID" > "\$T/wpa/scan"
		echo "\$(cut -d. -f1 "\$T/proc/uptime")" > "\$T/associated_at"
	fi
	;;
esac
exit 0
EOF
	cat > "$WORK/bin/wpa_supplicant" << 'EOF'
#!/bin/sh
echo "wpa_supplicant $*" >> "$T/calls"
[ -e "$T/wpa_start_fails" ] && exit 1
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
[ -e "$T/gateway_answers" ]
EOF
	cat > "$WORK/bin/sleep" << 'EOF'
#!/bin/sh
case "$1" in *.*) ;; *) echo "sleep $1" >> "$T/calls" ;; esac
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
	echo opendot-watchdo > "$T/proc/1/comm"
	printf 'ELF\000opendot-watchdogd: network lost for %%d s, rebooting once...' > "$T/proc/1/exe"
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

run_step() {
	PATH="$1:$PATH" OPENDOT_WIFI_RUN="$T/run" OPENDOT_WIFI_CTRL="$T/ctrl" OPENDOT_PROC="$T/proc" \
		OPENDOT_SYSNET="$T/sys" OPENDOT_KMSG="$T/kmsg" OPENDOT_KILL="$WORK/bin/fakekill" \
		OPENDOT_WIFI_CALL_SECONDS="${CALL_SECONDS:-10}" $SHELL_UNDER_TEST "$SCRIPT" step
}

at() {
	echo "$1.42 9999.00" > "$T/proc/uptime"
	run_step "$WORK/bin"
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
	check "no reboot or driver reload" "$(grep -cE '^(reboot|halt|poweroff|rmmod|modprobe)' "$T/calls")" 0
	check "no second udhcpc" "$(count '^udhcpc')" 0
	check "runtime configuration unchanged" "$(cksum < "$T/run/wpa_supplicant.conf")" "$cfg_sum"
	check "no configuration written by wpa_cli" "$(grep -cE 'wpa_cli (save_config|set_network|add_network|remove_network|reconfigure|enable_network|disable_network)' "$T/calls")" 0
	check "logs carry no SSID" "$(cat "$T/run/recover.log" "$T/kmsg" 2> /dev/null | grep -c -e "$SSID" -e "$OTHER" -e "$ABSENT")" 0
	check "logs carry no address" "$(cat "$T/run/recover.log" "$T/kmsg" 2> /dev/null | grep -cE '([0-9a-f]{2}:){5}|192\.0\.2\.')" 0
	check "no temporary files left" "$(find "$T/run" -name 'call.*' -o -name 'act.out' | wc -l | tr -d ' ')" 0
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

CASE=failed-link-restoration
setup
scans_stuck
touch "$T/fail_once" "$T/ap_back"
at 615
at 915
check "failed to restore the link" "$(cat "$T/wpa/state")" INTERFACE_DISABLED
touch "$T/run/recover-hold"
at 930
check "hold defers the retry" "$(count '^ip link set wlan0 up')" 1
rm "$T/run/recover-hold"
at 945
at 960
check "restore retried" "$(count '^ip link set wlan0 up')" 2
check "connected after retry" "$(cat "$T/wpa/state")" COMPLETED
check "lease renewed" "$(count '^kill -USR1 200$')" 1
common_checks

CASE=changed-network-then-unresponsive
setup
scans_stuck
printf '0\t%s\tany\t\n' "$ABSENT" > "$T/wpa/networks"
at 615
touch "$T/wpa/hung"
at 1215
check "no restart after a known runtime change" "$(count '^kill 100$')" 0
common_checks

CASE=swapped-disabled-flags
setup
echo ASSOCIATING > "$T/wpa/state"
printf 'network={\nssid="%s"\ndisabled=1\n}\nnetwork={\nssid="%s"\n}\n' "$SSID" "$OTHER" > "$T/run/wpa_supplicant.conf"
cfg_sum=$(cksum < "$T/run/wpa_supplicant.conf")
printf '0\t%s\tany\t\n1\t%s\tany\t[DISABLED]\n' "$SSID" "$OTHER" > "$T/wpa/networks"
at 615
at 1215
check "disabled flag must match each network" "$(count '^kill 100$')" 0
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
at $((renewed + 180))
check "renew waits for a separate step after release" "$(count '^kill -USR1 200$')" 1
run_until $((renewed + 195)) $((renewed + 240)) 15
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
at 600
touch "$T/wpa/hung"
run_until 615 1300
check "no ctrl rungs" "$(grep -cE '^(ip link|wpa_cli (scan|reassociate)$)' "$T/calls")" 0
check "restart after 600 s" "$(count '^wpa_supplicant ')" 1
common_checks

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

echo "$TESTS checks, $FAILS failed ($SHELL_UNDER_TEST)"
[ "$FAILS" = 0 ]
