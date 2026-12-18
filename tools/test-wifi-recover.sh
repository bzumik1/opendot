#!/bin/sh
set -u

ROOT=$(cd "$(dirname "$0")/.." && pwd)
SCRIPT=$ROOT/buildroot/board/cannoli/rootfs-overlay/usr/sbin/opendot-wifi-recover
SHELL_UNDER_TEST=${SHELL_UNDER_TEST:-sh}
SSID=TestNet-Example
OTHER=Neighbour-Example
FAILS=0
TESTS=0

WORK=$(mktemp -d "${TMPDIR:-/tmp}/wifi-recover-test.XXXXXX")
trap 'rm -rf "$WORK"' EXIT

stubs() {
	mkdir -p "$WORK/bin"
	cat > "$WORK/bin/wpa_cli" << 'EOF'
#!/bin/sh
while [ $# -gt 0 ]; do
	case "$1" in -p | -i) shift 2 ;; *) break ;; esac
done
echo "wpa_cli $*" >> "$T/calls"
[ -e "$T/wpa/hung" ] && exit 1
case "$1" in
status) printf 'bssid=00:11:22:33:44:55\nssid=TestNet-Example\nwpa_state=%s\nip_address=192.0.2.10\naddress=02:00:00:00:00:01\n' "$(cat "$T/wpa/state")" ;;
scan_results) printf 'bssid / frequency / signal level / flags / ssid\n'; cat "$T/wpa/scan" 2> /dev/null ;;
list_networks) printf 'network id / ssid / bssid / flags\n'; cat "$T/wpa/networks" ;;
scan) cat "$T/wpa/scan_reply" 2> /dev/null || echo OK ;;
*) echo OK ;;
esac
EOF
	cat > "$WORK/bin/ip" << 'EOF'
#!/bin/sh
echo "ip $*" >> "$T/calls"
case "$*" in
"-4 addr show dev wlan0") [ -e "$T/ipv4" ] && echo "    inet 192.0.2.10/24 brd 192.0.2.255 scope global wlan0" ;;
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
exit 0
EOF
	for cmd in reboot halt poweroff udhcpc rmmod modprobe; do
		printf '#!/bin/sh\necho "%s $*" >> "$T/calls"\n' "$cmd" > "$WORK/bin/$cmd"
	done
	chmod +x "$WORK/bin/"*
}

setup() {
	T=$WORK/case-$TESTS
	rm -rf "$T"
	mkdir -p "$T/run" "$T/proc/net" "$T/proc/100" "$T/proc/200" "$T/wpa" "$T/sys/wlan0"
	export T
	echo wpa_supplicant > "$T/proc/100/comm"
	echo udhcpc > "$T/proc/200/comm"
	echo 100 > "$T/run/wpa_supplicant.pid"
	echo 200 > "$T/run/udhcpc.pid"
	echo 300 > "$T/nextpid"
	printf 'ctrl_interface=DIR=/run/wpa_supplicant\nupdate_config=0\nnetwork={\n\tssid="%s"\n\tpsk="example-passphrase"\n}\n' "$SSID" > "$T/run/wpa_supplicant.conf"
	printf '0\t%s\tany\t[CURRENT]\n' "$SSID" > "$T/wpa/networks"
	echo COMPLETED > "$T/wpa/state"
	printf '00:11:22:33:44:55\t2412\t-50\t[WPA2-PSK-CCMP][ESS]\t%s\n00:11:22:33:44:66\t2437\t-70\t[WPA2-PSK-CCMP][ESS]\t%s\n' "$SSID" "$OTHER" > "$T/wpa/scan"
	touch "$T/ipv4" "$T/gateway_answers"
	route_up
	: > "$T/calls"
	: > "$T/kmsg"
	cfg_sum=$(cksum < "$T/run/wpa_supplicant.conf")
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

disassociate_ap_missing() {
	echo SCANNING > "$T/wpa/state"
	printf '00:11:22:33:44:66\t2437\t-70\t[WPA2-PSK-CCMP][ESS]\t%s\n' "$OTHER" > "$T/wpa/scan"
}

associate() {
	echo COMPLETED > "$T/wpa/state"
	printf '00:11:22:33:44:55\t2412\t-50\t[WPA2-PSK-CCMP][ESS]\t%s\n' "$SSID" > "$T/wpa/scan"
}

at() {
	echo "$1.42 9999.00" > "$T/proc/uptime"
	PATH="$WORK/bin:$PATH" OPENDOT_WIFI_RUN="$T/run" OPENDOT_WIFI_CTRL="$T/ctrl" OPENDOT_PROC="$T/proc" \
		OPENDOT_SYSNET="$T/sys" OPENDOT_KMSG="$T/kmsg" OPENDOT_KILL="$WORK/bin/fakekill" \
		$SHELL_UNDER_TEST "$SCRIPT" step
}

run_until() {
	from=$1
	to=$2
	by=${3:-15}
	s=$from
	while [ "$s" -le "$to" ]; do
		at "$s"
		s=$((s + by))
	done
}

count() {
	grep -c -- "$1" "$T/calls"
}

check() {
	TESTS=$((TESTS + 1))
	if [ "$2" = "$3" ]; then
		:
	else
		echo "FAIL [$CASE] $1: expected '$3', got '$2'"
		FAILS=$((FAILS + 1))
	fi
}

common_checks() {
	check "no reboot or driver reload" "$(grep -cE '^(reboot|halt|poweroff|rmmod|modprobe)' "$T/calls")" 0
	check "no second udhcpc" "$(count '^udhcpc')" 0
	check "runtime configuration unchanged" "$(cksum < "$T/run/wpa_supplicant.conf")" "$cfg_sum"
	check "no configuration written by wpa_cli" "$(grep -cE 'wpa_cli (save_config|set_network|add_network|remove_network|reconfigure)' "$T/calls")" 0
	check "logs carry no SSID" "$(cat "$T/run/recover.log" "$T/kmsg" 2> /dev/null | grep -c -e "$SSID" -e "$OTHER")" 0
	check "logs carry no address" "$(cat "$T/run/recover.log" "$T/kmsg" 2> /dev/null | grep -cE '([0-9a-f]{2}:){5}|192\.0\.2\.')" 0
}

stubs

CASE=healthy
setup
run_until 200 4000 60
check "no actions" "$(grep -cvE '^(wpa_cli (status|scan_results|list_networks)|ip -4 addr show|arping)' "$T/calls")" 0
check "silent log" "$(wc -l < "$T/run/recover.log" | tr -d ' ')" 1
common_checks

CASE=c1-scan-stuck
setup
at 600
disassociate_no_scan
run_until 615 1300
run_until 1315 9000 60
check "one scan request" "$(count '^wpa_cli scan$')" 1
check "reassociate twice (rung and link cycle)" "$(count '^wpa_cli reassociate')" 2
check "link down once" "$(count '^ip link set wlan0 down')" 1
check "link up once" "$(count '^ip link set wlan0 up')" 1
check "three supplicant restarts in the episode" "$(count '^wpa_supplicant ')" 3
check "restart uses the runtime file" "$(grep '^wpa_supplicant ' "$T/calls" | grep -c -- "-c $T/run/wpa_supplicant.conf")" 3
check "old supplicant stopped first" "$(count '^kill 100$')" 1
check "scan requested at 60 s" "$(grep -c 'no-scan for 6[0-9] s, requesting a scan' "$T/run/recover.log")" 1
check "restart cap logged" "$(grep -c 'no further wpa_supplicant restarts' "$T/run/recover.log")" 1
check "no DHCP signals while disassociated" "$(count '^kill -USR')" 0
common_checks

CASE=c1-recovers-after-link-cycle
setup
at 600
disassociate_no_scan
run_until 615 915
associate
at 930
check "no supplicant restart" "$(count '^wpa_supplicant ')" 0
check "lease renewed once after reassociation" "$(count '^kill -USR1 200$')" 1
run_until 945 2000
check "renewed only once" "$(count '^kill -USR1 200$')" 1
check "associated logged at start and after the return only" "$(grep -c 'state associated' "$T/run/recover.log")" 2
common_checks

CASE=ap-outage
setup
at 600
disassociate_ap_missing
run_until 615 8000 120
check "no actions during an AP outage" "$(grep -cE '^(wpa_cli (scan|reassociate)$|ip link|wpa_supplicant |kill)' "$T/calls")" 0
associate
at 8015
check "renew after the AP returns" "$(count '^kill -USR1 200$')" 1
common_checks

CASE=visible-not-associating
setup
at 600
echo ASSOCIATING > "$T/wpa/state"
run_until 615 1300
check "scan" "$(count '^wpa_cli scan$')" 1
check "link cycle" "$(count '^ip link set wlan0 down')" 1
check "one restart by 1300 s" "$(count '^wpa_supplicant ')" 1
check "class logged" "$(grep -c 'state no-association' "$T/run/recover.log")" 1
common_checks

CASE=stale-lease
setup
at 600
rm "$T/gateway_answers"
run_until 615 2700
check "renew after 60 s" "$(grep -c 'usable lease for 6[0-9] s, renewing' "$T/run/recover.log")" 1
check "release and renew after 180 s" "$(count '^kill -USR2 200$')" 1
check "renews: first, after release, then spaced" "$(count '^kill -USR1 200$')" 3
check "no Wi-Fi actions while associated" "$(grep -cE '^(wpa_cli (scan|reassociate)$|ip link|wpa_supplicant )' "$T/calls")" 0
touch "$T/gateway_answers"
at 2715
check "recovery logged" "$(grep -c 'lease and gateway usable again' "$T/run/recover.log")" 1
common_checks

CASE=no-ipv4
setup
at 600
rm "$T/ipv4"
route_down
run_until 615 900
check "renew and release" "$(count '^kill -USR')" 3
common_checks

CASE=connect-running
setup
mkdir -p "$T/proc/400"
printf '/bin/sh\000/etc/init.d/S41wifi\000start\000' > "$T/proc/400/cmdline"
echo 400 > "$T/run/connect.pid"
disassociate_no_scan
run_until 15 3000
check "no actions while S41wifi connects" "$(grep -cE '^(wpa_cli (scan|reassociate)$|ip link|wpa_supplicant |kill)' "$T/calls")" 0
common_checks

CASE=hold
setup
at 600
touch "$T/run/recover-hold"
disassociate_no_scan
run_until 615 3000
check "no actions under hold" "$(grep -cE '^(wpa_cli (scan|reassociate)$|ip link|wpa_supplicant |kill)' "$T/calls")" 0
check "decisions logged" "$(grep -c 'hold: would' "$T/run/recover.log")" 4
rm "$T/run/recover-hold"
run_until 3015 3315
check "restart budget kept under hold" "$(count '^wpa_supplicant ')" 1
common_checks

CASE=daemon-missing
setup
at 600
rm -rf "$T/proc/200"
disassociate_no_scan
run_until 615 5000 120
check "nothing restarted" "$(grep -cE '^(wpa_cli (scan|reassociate)$|ip link|wpa_supplicant |kill|udhcpc)' "$T/calls")" 0
check "logged once" "$(grep -c 'left to the watchdog' "$T/run/recover.log")" 1
common_checks

CASE=supplicant-hung
setup
at 600
touch "$T/wpa/hung"
run_until 615 1300
check "no ctrl rungs" "$(grep -cE '^(ip link|wpa_cli (scan|reassociate)$)' "$T/calls")" 0
check "restart after 600 s" "$(count '^wpa_supplicant ')" 1
common_checks

CASE=supplicant-does-not-stop
setup
at 600
disassociate_no_scan
touch "$T/kill_ignored"
run_until 615 1300
check "no second instance" "$(count '^wpa_supplicant ')" 0
check "logged" "$(grep -c 'did not stop' "$T/run/recover.log")" 1
common_checks

CASE=boot-cap
setup
at 600
s=615
for _ in 1 2 3 4; do
	disassociate_no_scan
	run_until "$s" $((s + 6000)) 60
	s=$((s + 6015))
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
check "diag changes nothing" "$(grep -cE '^(wpa_cli (scan|reassociate)$|ip link|wpa_supplicant |kill)' "$T/calls")" 0

echo "$TESTS checks, $FAILS failed ($SHELL_UNDER_TEST)"
[ "$FAILS" = 0 ]
