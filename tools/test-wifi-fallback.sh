#!/bin/sh
set -u

ROOT=$(cd "$(dirname "$0")/.." && pwd)
BOARD=$ROOT/buildroot/board/cannoli
SHELL_UNDER_TEST=${SHELL_UNDER_TEST:-sh}
FAILS=0
TESTS=0

WORK=$(mktemp -d "${TMPDIR:-/tmp}/wifi-fallback-test.XXXXXX")
trap 'rm -rf "$WORK"' EXIT

check() {
	TESTS=$((TESTS + 1))
	if [ "$2" = "$3" ]; then
		echo "ok   $1"
	else
		FAILS=$((FAILS + 1))
		echo "FAIL $1"
		printf '%s\n' "$2" | sed 's/^/     got  /'
		printf '%s\n' "$3" | sed 's/^/     want /'
	fi
}

HEAD="ctrl_interface=DIR=$WORK/conf/ctrl
update_config=0"

wifi_case() {
	rm -rf "$WORK/conf"
	mkdir -p "$WORK/conf/etc" "$WORK/conf/run" "$WORK/conf/net/wlan0" "$WORK/conf/bin"
	sed -e '/^case "\$1" in$/,$d' \
		-e "s|^CONF=.*|CONF=$WORK/conf/etc/wpa_supplicant.conf|" \
		-e "s|^KEPT_MAC=.*|KEPT_MAC=$WORK/conf/none|" \
		-e "s|^RUN=.*|RUN=$WORK/conf/run|" \
		-e "s|^CTRL=.*|CTRL=$WORK/conf/ctrl|" \
		-e "s|/sys/class/net|$WORK/conf/net|g" \
		-e "s|/proc/idme|$WORK/conf/none|g" \
		-e "s|/sys/firmware/devicetree|$WORK/conf/none|g" \
		-e "s|/proc/uptime|$WORK/conf/uptime|g" \
		-e 's|"/proc/$pid/cmdline"|"conf-proc/$pid"|g' \
		-e "s|/dev/kmsg|/dev/null|g" "$BOARD/rootfs-overlay/etc/init.d/S41wifi" > "$WORK/conf/lib"
	echo "100.00 100.00" > "$WORK/conf/uptime"
	cat > "$WORK/conf/bin/wpa_supplicant" << EOF
#!/bin/sh
conf=
while [ \$# -gt 0 ]; do
	[ "\$1" != -c ] || conf=\$2
	shift
done
echo wpa_supplicant >> "$WORK/conf/calls"
cp "\$conf" "$WORK/conf/seen"
[ ! -e "$WORK/conf/reject" ] || ! grep -q -f "$WORK/conf/reject" "\$conf"
EOF
	for name in ip hostname; do
		printf '#!/bin/sh\nexit 0\n' > "$WORK/conf/bin/$name"
	done
	printf '#!/bin/sh\necho udhcpc >> "%s"\n[ ! -e publish ] || mv publish armed\n[ ! -e replaced ] || mv replaced run/wpa_supplicant.conf\n' "$WORK/conf/calls" > "$WORK/conf/bin/udhcpc"
	cat > "$WORK/conf/bin/timeout-of" << EOF
#!/bin/sh
read -r up _ < "$WORK/conf/uptime"
up=\${up%.*}\${up#*.}
up=\$((up + 1000))
echo "\$((up / 100)).\$((up / 10 % 10))\$((up % 10)) 0" > "$WORK/conf/uptime"
echo "'\$1' command timed out."
EOF
	cat > "$WORK/conf/wpa-cli" << EOF
shift 4
if [ "\$1" = status ]; then
	if [ -e "$WORK/conf/slow" ] && grep -qsx udhcpc "$WORK/conf/calls"; then
		rm "$WORK/conf/slow"
		exec timeout-of STATUS
	fi
	if [ -e "$WORK/conf/after-dhcp" ] && grep -qsx udhcpc "$WORK/conf/calls"; then
		mv "$WORK/conf/after-dhcp" "$WORK/conf/status"
	fi
	if [ -s "$WORK/conf/silence" ] && [ -s "$WORK/conf/cli" ]; then
		gap=\$(head -n 1 "$WORK/conf/silence")
		sed 1d "$WORK/conf/silence" > "$WORK/conf/silence.rest"
		cat "$WORK/conf/silence.rest" > "$WORK/conf/silence"
		[ "\$gap" = LATE ] || exec timeout-of STATUS
		timeout-of STATUS > /dev/null
	fi
	if [ -e "$WORK/conf/later" ]; then
		read -r up _ < "$WORK/conf/uptime"
		read -r last < "$WORK/conf/until"
		[ \${up%.*}\${up#*.} -lt \$((last - 80000)) ] || mv "$WORK/conf/later" "$WORK/conf/status"
	fi
	[ ! -e "$WORK/conf/then" ] || [ ! -s "$WORK/conf/times" ] || mv "$WORK/conf/then" "$WORK/conf/status"
	from="$WORK/conf/status"
	[ ! -e "$WORK/conf/locked" ] || flock -n "$WORK/conf/run/recover.lock" true || from="$WORK/conf/locked"
	while IFS= read -r line; do echo "\$line"; done < "\$from"
else
	echo "\$*" >> "$WORK/conf/cli"
	[ ! -e "$WORK/conf/swap" ] || mv "$WORK/conf/swap" "$WORK/conf/run/wpa_supplicant.conf"
	if [ -e "$WORK/conf/holding" ]; then
		if flock -n "$WORK/conf/run/recover.lock" true; then echo free; else echo held; fi >> "$WORK/conf/holding"
	fi
	if [ -e "$WORK/conf/hang" ]; then
		: > "$WORK/conf/hanging"
		exec /bin/sleep 5
	fi
	[ "\$1" != scan ] || cp "$WORK/conf/run/wpa_supplicant.conf" "$WORK/conf/at-scan"
	cat "$WORK/conf/uptime" >> "$WORK/conf/times"
	reply=OK
	if [ -s "$WORK/conf/reply.\$1" ]; then
		reply=\$(head -n 1 "$WORK/conf/reply.\$1")
		sed 1d "$WORK/conf/reply.\$1" > "$WORK/conf/reply.rest"
		cat "$WORK/conf/reply.rest" > "$WORK/conf/reply.\$1"
	fi
	[ "\$1" = set_network ] || [ ! -e "$WORK/conf/next" ] || mv "$WORK/conf/next" "$WORK/conf/status"
	[ "\$reply" != TIMEOUT ] || exec timeout-of "\$1"
	[ "\$reply" != SLOW ] || { timeout-of "\$1" > /dev/null; reply=OK; }
	echo "\$reply"
fi
EOF
	printf 'id=0\nwpa_state=COMPLETED\n' > "$WORK/conf/status"
	cat >> "$WORK/conf/lib" << EOF
sleep() {
	read -r up _ < "$WORK/conf/uptime"
	up=\${up%.*}\${up#*.}
	case \$1 in 0.1) up=\$((up + 10)) ;; *) up=\$((up + \$1 * 100)) ;; esac
	echo "\$((up / 100)).\$((up / 10 % 10))\$((up % 10)) 0" > "$WORK/conf/uptime"
	read -r last < "$WORK/conf/until"
	if [ -e "$WORK/conf/holding" ]; then
		if flock -n "$WORK/conf/run/recover.lock" true; then echo slept free; else echo slept held; fi >> "$WORK/conf/holding"
	fi
	[ ! -e "$WORK/conf/ends" ] || . "$WORK/conf/ends"
	[ \$up -lt \$last ] || exit 0
}
[ ! -e "$WORK/conf/held" ] || { exec 8>> "$WORK/conf/run/recover.lock"; flock -n 8; }
kill() {
	echo "kill \$*" >> "$WORK/conf/cli"
	[ ! -e "$WORK/conf/holding" ] || if flock -n "$WORK/conf/run/recover.lock" true; then echo killed free; else echo killed held; fi >> "$WORK/conf/holding"
}
wpa_cli() { . "$WORK/conf/wpa-cli"; }
EOF
	command -v flock > /dev/null || cat > "$WORK/conf/bin/flock" << 'EOF'
#!/usr/bin/perl
use Fcntl qw(:flock);
$^F = 255;
my $mode = LOCK_EX;
while (@ARGV && $ARGV[0] =~ /^-/) {
	my $option = shift;
	$mode |= LOCK_NB if $option eq "-n";
	$mode = LOCK_UN if $option eq "-u";
}
my $target = shift;
open(my $file, $target =~ /^\d+$/ ? ">>&=" : ">>", $target) or exit 1;
flock($file, $mode) or exit 1;
exec @ARGV if @ARGV;
EOF
	chmod 0755 "$WORK/conf/bin"/*
	main=$WORK/conf/etc/wpa_supplicant.conf
	kept=$WORK/conf/etc/fallback.conf
}

connected() {
	(
		cd "$WORK/conf" || exit 1
		rm -f calls seen run/names
		read -r up _ < uptime
		up=${up%.*}${up#*.}
		echo $((up + 100000)) > until
		PATH="$1:$WORK/conf/bin:$PATH" $SHELL_UNDER_TEST -uc '. ./lib; connect' > /dev/null 2>&1
		echo "exit $?"
		cat calls 2> /dev/null
	)
}

built() {
	case "$(connected "$1")" in
	"exit 0
wpa_supplicant
udhcpc") echo usable ;;
	"exit 1") echo empty ;;
	*) echo unexpected ;;
	esac
	runtime
}

runtime() {
	grep -vx '# end' "$WORK/conf/run/wpa_supplicant.conf"
}

conf_tests() {
	awk_dir=$1
	awk_name=$2
	wifi_case

	printf 'ctrl_interface=/elsewhere\ncountry=CZ\nnetwork={\n\tssid="new"\n\tpsk="one"\n}\n' > "$main"
	check "$awk_name: a configuration without fallback networks is unchanged" "$(built "$awk_dir")" "usable
$HEAD
country=CZ
network={
	ssid=\"new\"
	psk=\"one\"
}"

	printf 'update_config=1\ncountry=US\nnetwork={\n\tssid="old"\n\tpriority=9\n\tkey_mgmt=NONE\n}\nap_scan=1\nnetwork = {\n\tssid="older"\n\t}\n' > "$kept"
	check "$awk_name: fallback networks follow with a lower priority and without their own settings" "$(built "$awk_dir")" "usable
$HEAD
country=CZ
network={
	ssid=\"new\"
	psk=\"one\"
}
network={
	ssid=\"old\"
	key_mgmt=NONE
	priority=-1
}
network = {
	ssid=\"older\"
	priority=-1
	}"

	printf 'network={\n\tssid="new"\n\tpriority=3\n}\nnetwork={\n\tssid="newer"\n\tpriority = -7\n}\n' > "$main"
	printf 'network={\n\tssid="old"\n}\n' > "$kept"
	check "$awk_name: the fallback priority is below the lowest one of the configuration" "$(built "$awk_dir")" "usable
$HEAD
network={
	ssid=\"new\"
	priority=3
}
network={
	ssid=\"newer\"
	priority = -7
}
network={
	ssid=\"old\"
	priority=-8
}"

	printf 'country=CZ\n' > "$main"
	check "$awk_name: fallback networks alone make the configuration usable" "$(built "$awk_dir")" "usable
$HEAD
country=CZ
network={
	ssid=\"old\"
	priority=-1
}"

	printf 'country=US\nfreq_list=2412\n' > "$kept"
	check "$awk_name: a fallback file without networks adds nothing" "$(built "$awk_dir")" "empty
$HEAD
country=CZ"

	printf 'network={\n\tssid="new"\n}\n' > "$main"
	rm "$kept"
	printf 'network={\n\tssid="elsewhere"\n}\n' > "$WORK/conf/elsewhere"
	ln -s ../elsewhere "$kept"
	check "$awk_name: a fallback file that is a link is not read" "$(built "$awk_dir")" "usable
$HEAD
network={
	ssid=\"new\"
}"

	rm "$kept"
	printf 'network={\n\tssid="adhoc"\n\tmode=1\n}\nnetwork={\n\tssid="old"\n\tmode = 0\n\tdisabled=1\n}\nnetwork={\n\tssid="group"\n\tdisabled=2\n}\nnetwork={\n\tssid="point"\n\tmode=2\n}\n' > "$kept"
	check "$awk_name: a fallback network that is not a plain station network is left out" "$(built "$awk_dir")" "usable
$HEAD
network={
	ssid=\"new\"
}
network={
	ssid=\"old\"
	mode = 0
	disabled=1
	priority=-1
}"

	printf 'network={\n\tssid="new"\n\tmode=1\n}\n' > "$main"
	printf 'network={\n\tssid="adhoc"\n\tmode=1\n}\n' > "$kept"
	check "$awk_name: the configuration itself keeps a network of another mode" "$(built "$awk_dir")" "usable
$HEAD
network={
	ssid=\"new\"
	mode=1
}"

	printf 'network={\n\tssid="new"\n}\n' > "$main"
	printf 'network={\n\tssid="old"\n}\nnetwork={\n\tssid="cut"\n\tpsk="sho' > "$kept"
	check "$awk_name: a fallback network that does not end is left out" "$(built "$awk_dir")" "usable
$HEAD
network={
	ssid=\"new\"
}
network={
	ssid=\"old\"
	priority=-1
}"

	printf 'network={\n\tssid="old"\n}\nnetwork={\n\tssid="odd"\n\tsae_password="x"\n}\n' > "$kept"
	echo sae_password > "$WORK/conf/reject"
	check "$awk_name: wpa_supplicant starts without fallback networks it refuses" "$(connected "$awk_dir")" "exit 0
wpa_supplicant
wpa_supplicant
udhcpc"
	check "$awk_name: the second start has the configuration alone" "$(grep -vx '# end' "$WORK/conf/seen")" "$HEAD
network={
	ssid=\"new\"
}"
	check "$awk_name: the log names the refused fallback networks" \
		"$(grep -c 'did not start with the fallback networks; trying without them' "$WORK/conf/run/wifi.log")" 1

	echo ssid > "$WORK/conf/reject"
	check "$awk_name: a refused configuration is tried once more without fallback networks and then given up" \
		"$(connected "$awk_dir")" "exit 1
wpa_supplicant
wpa_supplicant"

	rm "$kept"
	check "$awk_name: a refused configuration without fallback networks is tried once" "$(connected "$awk_dir")" "exit 1
wpa_supplicant"

	printf 'country=CZ\n' > "$main"
	printf 'network={\n\tssid="old"\n}\n' > "$kept"
	check "$awk_name: refused fallback networks alone are not tried again" "$(connected "$awk_dir")" "exit 1
wpa_supplicant"
}

asked() {
	: > "$WORK/conf/cli"
	connected "$1" > /dev/null
	cat "$WORK/conf/cli"
}

probe_tests() {
	awk_dir=$1
	awk_name=$2
	wifi_case

	printf 'network={\n\tssid="new"\n}\nnetwork={\n\tssid="open"\n\tscan_ssid=0\n}\nnetwork={\n\tssid="quiet"\n\t scan_ssid = 1\n}\n' > "$main"
	check "$awk_name: nothing is asked for by name while a network connects" "$(asked "$awk_dir")" ""

	echo wpa_state=SCANNING > "$WORK/conf/status"
	: > "$WORK/conf/times"
	echo "100.00 100.00" > "$WORK/conf/uptime"
	check "$awk_name: without a network every block that does not say is asked for by name, and no search is forced" "$(asked "$awk_dir")" "set_network 0 scan_ssid 1"
	check "$awk_name: the name is not asked for before 8 s" "$(head -n 1 "$WORK/conf/times" | cut -d. -f1)" 108
	check "$awk_name: the runtime file is replaced and stays private" \
		"$(ls -l "$WORK/conf/run/wpa_supplicant.conf" | cut -c1-10) $(find "$WORK/conf/run" -name 'wpa_supplicant.conf.*' | wc -l | tr -d ' ')" "-rw------- 0"
	check "$awk_name: the runtime file says the same and keeps explicit choices" "$(runtime)" "$HEAD
network={
	ssid=\"new\"
	scan_ssid=1
}
network={
	ssid=\"open\"
	scan_ssid=0
}
network={
	ssid=\"quiet\"
	 scan_ssid = 1
}"
	check "$awk_name: the first start of wpa_supplicant asks for no name" "$(grep -c '	scan_ssid=1' "$WORK/conf/seen")" 0
	check "$awk_name: the log says when names are asked for" \
		"$(grep -c 'no configured network after 8 s; searching for hidden ones by name' "$WORK/conf/run/wifi.log")" 1

	printf 'network={\n\tssid="quiet"\n\tscan_ssid=1\n}\n' > "$main"
	check "$awk_name: nothing is changed when every block already says" "$(asked "$awk_dir")" ""

	printf 'network={\n\tssid="new"\n}\n' > "$main"
	printf 'network={\n\tssid="adhoc"\n\tmode=1\n}\nnetwork={\n\tssid="old"\n}\n' > "$kept"
	check "$awk_name: fallback networks are asked for by their number in the runtime file" "$(asked "$awk_dir")" "set_network 0 scan_ssid 1
set_network 1 scan_ssid 1"
	check "$awk_name: a fallback network gets the name search and keeps its priority" "$(runtime)" "$HEAD
network={
	ssid=\"new\"
	scan_ssid=1
}
network={
	ssid=\"old\"
	priority=-1
	scan_ssid=1
}"

	printf 'id=1\nwpa_state=COMPLETED\n' > "$WORK/conf/status"
	check "$awk_name: on a fallback network, only the configured one is asked for and one search is sent" "$(asked "$awk_dir")" "set_network 0 scan_ssid 1
scan"
	check "$awk_name: there the runtime file asks for the configured network only" "$(grep -vx '# end' "$WORK/conf/at-scan")" "$HEAD
network={
	ssid=\"new\"
	scan_ssid=1
}
network={
	ssid=\"old\"
	priority=-1
}"

	printf 'FAIL-BUSY\nFAIL-BUSY\n' > "$WORK/conf/reply.scan"
	check "$awk_name: a refused search is sent again until it is taken" "$(asked "$awk_dir")" "set_network 0 scan_ssid 1
scan
scan
scan"

	mkdir -p "$WORK/conf/conf-proc"
	echo udhcpc > "$WORK/conf/conf-proc/4242"
	echo 4242 > "$WORK/conf/run/udhcpc.pid"
	printf 'id=0\nwpa_state=COMPLETED\n' > "$WORK/conf/next"
	check "$awk_name: a move to the configured network asks for a new address once" "$(asked "$awk_dir")" "set_network 0 scan_ssid 1
scan
kill -USR1 4242"

	printf 'id=1\nwpa_state=COMPLETED\n' > "$WORK/conf/status"
	check "$awk_name: staying on the fallback network leaves the client alone" "$(asked "$awk_dir")" "set_network 0 scan_ssid 1
scan"

	printf 'id=0\nwpa_state=COMPLETED\n' > "$WORK/conf/next"
	printf 'FAIL-BUSY\nFAIL-BUSY\n' > "$WORK/conf/reply.scan"
	check "$awk_name: the search is not repeated once the configured network is joined" "$(asked "$awk_dir")" "set_network 0 scan_ssid 1
scan
kill -USR1 4242"
	rm -f "$WORK/conf/reply.scan"

	printf 'id=0\nwpa_state=COMPLETED\n' > "$WORK/conf/status"
	: > "$WORK/conf/slow"
	check "$awk_name: a status request without an answer on the configured network changes nothing" "$(asked "$awk_dir")" ""
	rm -f "$WORK/conf/slow"
	rm -f "$WORK/conf/run/udhcpc.pid"

	echo wpa_state=SCANNING > "$WORK/conf/status"
	echo 'ssid="old"' > "$WORK/conf/reject"
	check "$awk_name: refused fallback networks are not asked for" "$(asked "$awk_dir")" "set_network 0 scan_ssid 1"
	rm -f "$WORK/conf/reject"

	printf 'id=0\nwpa_state=COMPLETED\n' > "$WORK/conf/status"
	check "$awk_name: on the configured network, a fallback file changes nothing" "$(asked "$awk_dir")" ""

	echo "'STATUS' command timed out." > "$WORK/conf/status"
	check "$awk_name: without an answer to status no name is asked for" "$(asked "$awk_dir")" ""

	echo wpa_state=SCANNING > "$WORK/conf/status"
	: > "$WORK/conf/times"
	printf 'id=1\nwpa_state=COMPLETED\n' > "$WORK/conf/then"
	check "$awk_name: after an early search by name a fallback network is kept without another search" "$(asked "$awk_dir")" "set_network 0 scan_ssid 1"

	rm "$kept"
	echo wpa_state=SCANNING > "$WORK/conf/status"
	echo FAIL > "$WORK/conf/reply.set_network"
	check "$awk_name: a name that is not taken is asked for again" "$(asked "$awk_dir")" "set_network 0 scan_ssid 1
set_network 0 scan_ssid 1"

	echo TIMEOUT > "$WORK/conf/reply.set_network"
	check "$awk_name: a name without an answer is asked for again" "$(asked "$awk_dir")" "set_network 0 scan_ssid 1
set_network 0 scan_ssid 1"

	printf 'FAIL\nFAIL\nFAIL\nFAIL\nFAIL\nFAIL\n' > "$WORK/conf/reply.set_network"
	: > "$WORK/conf/run/wifi.log"
	check "$awk_name: a name is asked for again three times at most" "$(asked "$awk_dir" | grep -c set_network)" 4
	check "$awk_name: a name that was never taken is logged" \
		"$(grep -c 'did not answer OK for 0$' "$WORK/conf/run/wifi.log")" 1

	printf 'network={\n\tssid="a"\n}\nnetwork={\n\tssid="b"\n}\n' > "$main"
	printf 'TIMEOUT\nTIMEOUT\nTIMEOUT\nTIMEOUT\nTIMEOUT\nTIMEOUT\nTIMEOUT\nTIMEOUT\n' > "$WORK/conf/reply.set_network"
	check "$awk_name: all names together are given 30 s" "$(asked "$awk_dir" | grep -c set_network)" 3
	check "$awk_name: DHCP starts although no name was taken" "$(grep -cx udhcpc "$WORK/conf/calls")" 1
	rm -f "$WORK/conf/reply.set_network" "$WORK/conf/reply.rest"

	printf 'network={\n\tssid="a"\n}\nnetwork={\n\tssid="b"\n}\n' > "$main"
	printf 'network={\n\tssid="old"\n}\n' > "$kept"
	printf 'id=2\nwpa_state=COMPLETED\n' > "$WORK/conf/status"
	printf 'TIMEOUT\nTIMEOUT\nLATE\n' > "$WORK/conf/silence"
	: > "$WORK/conf/run/wifi.log"
	check "$awk_name: on a fallback network, no name is asked for after 30 s" "$(asked "$awk_dir")" "set_network 0 scan_ssid 1"
	check "$awk_name: the name given up there is logged" \
		"$(grep -c 'did not answer OK for 1$' "$WORK/conf/run/wifi.log")" 1

	printf 'TIMEOUT\nTIMEOUT\nTIMEOUT\n' > "$WORK/conf/silence"
	: > "$WORK/conf/run/wifi.log"
	check "$awk_name: on a fallback network, no name is asked for when the status stays silent" "$(asked "$awk_dir")" "set_network 0 scan_ssid 1"
	check "$awk_name: the name left over there is logged once" \
		"$(grep -c 'did not answer OK for' "$WORK/conf/run/wifi.log") $(grep -c 'did not answer OK for 1$' "$WORK/conf/run/wifi.log")" "1 1"

	printf 'network={\n\tssid="a"\n}\n' > "$main"
	printf 'id=1\nwpa_state=COMPLETED\n' > "$WORK/conf/status"
	printf 'TIMEOUT\nTIMEOUT\nLATE\n' > "$WORK/conf/silence"
	echo FAIL-BUSY > "$WORK/conf/reply.scan"
	check "$awk_name: on a fallback network, no search is sent after 30 s" "$(asked "$awk_dir")" "set_network 0 scan_ssid 1
scan"
	rm -f "$WORK/conf/reply.scan"

	printf 'network={\n\tssid="a"\n}\nnetwork={\n\tssid="b"\n}\n' > "$main"
	rm "$kept"
	echo wpa_state=SCANNING > "$WORK/conf/status"
	printf 'TIMEOUT\nTIMEOUT\nTIMEOUT\nLATE\n' > "$WORK/conf/silence"
	check "$awk_name: with nothing connected, a name is still asked for after 30 s without answers" "$(asked "$awk_dir")" "set_network 0 scan_ssid 1
set_network 1 scan_ssid 1"
	rm -f "$WORK/conf/silence"

	printf 'network={\n\tssid="a"\n}\nnetwork={\n\tssid="b"\n}\nnetwork={\n\tssid="c"\n}\n' > "$main"
	rm -f "$kept"
	echo wpa_state=SCANNING > "$WORK/conf/status"
	printf 'TIMEOUT\nTIMEOUT\nTIMEOUT\nTIMEOUT\n' > "$WORK/conf/silence"
	check "$awk_name: with nothing connected, time without answers does not use up the 30 s" "$(asked "$awk_dir")" "set_network 0 scan_ssid 1
set_network 1 scan_ssid 1
set_network 2 scan_ssid 1"
	rm -f "$WORK/conf/silence"

	printf 'network={\n\tssid="new"\n}\n' > "$main"
	printf 'network={\n\tssid="old"\n}\n' > "$kept"
	printf 'id=0\nwpa_state=COMPLETED\n' > "$WORK/conf/status"
	echo wpa_state=SCANNING > "$WORK/conf/after-dhcp"
	printf 'id=1\nwpa_state=COMPLETED\n' > "$WORK/conf/then"
	: > "$WORK/conf/times"
	echo FAIL > "$WORK/conf/reply.set_network"
	check "$awk_name: once a fallback network is joined, only the configured name is asked for again" "$(asked "$awk_dir")" "set_network 0 scan_ssid 1
set_network 0 scan_ssid 1
scan"
	printf 'network={\n\tssid="new"\n}\nnetwork={\n\tssid="next"\n}\n' > "$main"
	printf 'id=0\nwpa_state=COMPLETED\n' > "$WORK/conf/status"
	echo wpa_state=SCANNING > "$WORK/conf/after-dhcp"
	printf 'id=2\nwpa_state=COMPLETED\n' > "$WORK/conf/then"
	: > "$WORK/conf/times"
	echo FAIL > "$WORK/conf/reply.set_network"
	check "$awk_name: configured names still waiting are not dropped with the fallback ones" "$(asked "$awk_dir")" "set_network 0 scan_ssid 1
set_network 1 scan_ssid 1
set_network 0 scan_ssid 1
scan"
	rm -f "$WORK/conf/reply.set_network" "$WORK/conf/reply.rest" "$WORK/conf/then" "$WORK/conf/after-dhcp"

	printf 'network={\n\tssid="new"\n}\n' > "$main"
	printf 'network={\n\tssid="old"\n}\n' > "$kept"
	chmod 000 "$kept"
	printf 'id=0\nwpa_state=COMPLETED\n' > "$WORK/conf/status"
	if [ ! -r "$kept" ]; then
		check "$awk_name: a fallback file that cannot be read is left out" "$(built "$awk_dir")" "usable
$HEAD
network={
	ssid=\"new\"
}"
	fi
	rm -f "$kept"

	{
		printf 'network={\n\tssid="big"\n'
		for line in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30; do
			printf '\tid_str="%s padding padding padding padding padding padding padding padding"\n' "$line"
		done
		printf '}\n'
	} > "$main"
	echo old > "$WORK/conf/run/wpa_supplicant.conf"
	published=$(cd "$WORK/conf" && PATH="$awk_dir:$WORK/conf/bin:$PATH" $SHELL_UNDER_TEST -uc '. ./lib; trap "" XFSZ; ulimit -f 1; build_conf ""; echo "exit $?"' 2> /dev/null)
	check "$awk_name: a runtime file that cannot be written whole keeps the old one" \
		"$published $(cat "$WORK/conf/run/wpa_supplicant.conf") $(find "$WORK/conf/run" -name 'wpa_supplicant.conf.*' | wc -l | tr -d ' ')" "exit 1 old 0"

	rm -f "$WORK/conf/run/wpa_supplicant.conf.new"
	mkdir "$WORK/conf/run/wpa_supplicant.conf.new"
	check "$awk_name: each start writes the runtime file under a name of its own" "$(built "$awk_dir" | head -n 1)" usable
	rmdir "$WORK/conf/run/wpa_supplicant.conf.new"

	sed -n '/^build_conf() {$/,/^}$/p; /^empty_config() {$/,/^}$/p' "$BOARD/rootfs-overlay/etc/init.d/S41wifi" > "$WORK/conf/boot"
	printf 'network={\n\tssid="new"\n}\n' > "$main"
	booted=$(cd "$WORK/conf" && env -i PATH="$awk_dir:$PATH" $SHELL_UNDER_TEST -uc '. ./boot; CONF='"$main"'; CTRL=ctrl; RUN_CONF=run/boot.conf; PROBE_IDS=run/boot.ids; build_conf && echo ok' 2>&1)
	check "$awk_name: build_conf runs alone with what the Improv probe sets" "$booted" ok
	printf 'network={\n\tssid="a"\n}\nnetwork={\n\tssid="b"\n}\n' > "$main"
	for spare in "" old; do
		rm -f "$kept"
		[ -z "$spare" ] || printf 'network={\n\tssid="old"\n}\n' > "$kept"
		echo wpa_state=SCANNING > "$WORK/conf/status"
		printf 'TIMEOUT\nTIMEOUT\nTIMEOUT\nTIMEOUT\nTIMEOUT\nTIMEOUT\nTIMEOUT\nTIMEOUT\nTIMEOUT\nTIMEOUT\nTIMEOUT\nTIMEOUT\nTIMEOUT\nTIMEOUT\n' > "$WORK/conf/silence"
		: > "$WORK/conf/run/wifi.log"
		check "$awk_name: when the status stays silent until DHCP, one name is asked for and nothing else is sent${spare:+, also with fallback.conf}" \
			"$(asked "$awk_dir")" "set_network 0 scan_ssid 1"
		check "$awk_name: the names left over then are logged once${spare:+, also with fallback.conf}" \
			"$(grep -c 'did not answer OK for' "$WORK/conf/run/wifi.log") $(grep -c "did not answer OK for 1${spare:+ 2}\$" "$WORK/conf/run/wifi.log")" "1 1"
	done
	rm -f "$WORK/conf/silence" "$kept"

	mkdir -p "$WORK/conf/fail"
	cat > "$WORK/conf/fail/mv" << EOF
#!/bin/sh
case \$2 in */wpa_supplicant.conf) ;; *) exec /bin/mv "\$@" ;; esac
echo >> "$WORK/conf/published"
[ \$(wc -l < "$WORK/conf/published") -gt \$(cat "$WORK/conf/publishes") ] || exec /bin/mv "\$@"
exit 1
EOF
	chmod 0755 "$WORK/conf/fail/mv"
	printf 'network={\n\tssid="a"\n}\nnetwork={\n\tssid="b"\n}\n' > "$main"
	rm -f "$kept" "$WORK/conf/published"
	echo 1 > "$WORK/conf/publishes"
	echo wpa_state=SCANNING > "$WORK/conf/status"
	printf 'id=1\nwpa_state=COMPLETED\n' > "$WORK/conf/later"
	check "$awk_name: when the file with the names cannot be published, no name is asked for" "$(asked "$WORK/conf/fail:$awk_dir")" ""
	check "$awk_name: the file written at the start stays and DHCP starts" \
		"$(grep -c scan_ssid "$WORK/conf/run/wpa_supplicant.conf") $(grep -cx udhcpc "$WORK/conf/calls") $(find "$WORK/conf/run" -name 'wpa_supplicant.conf.*' | wc -l | tr -d ' ')" "0 1 0"

	record_tests "$awk_dir" "$awk_name"
	search_tests "$awk_dir" "$awk_name"
	early_lease_tests "$awk_dir" "$awk_name"
}

recorded() {
	(
		cd "$WORK/conf" || exit 1
		$SHELL_UNDER_TEST -c 'code=$(sed -n "/^read_names() {$/,/^}$/p; /^runtime_file_readable() {$/,/^}$/p" "$0")
			eval "$code"
			NAMES=run/names RUN_CONF=run/wpa_supplicant.conf RUN_CONF_BYTES=65536
			read_names && echo "$names_own/$names_ids" || echo none' "$BOARD/rootfs-overlay/usr/sbin/opendot-wifi-recover" 2> /dev/null
	)
}

ending() {
	read -r up _ < "$WORK/conf/uptime"
	up=${up%.*}${up#*.}
	cat > "$WORK/conf/ends" << EOF
if [ \$up -ge $((up + $1)) ] && grep -qsx udhcpc "$WORK/conf/calls"; then
	rm "$WORK/conf/ends"
	cp "$WORK/conf/cli" "$WORK/conf/at-end.cli"
	cp "$WORK/conf/run/wpa_supplicant.conf" "$WORK/conf/at-end.conf"
	$2
fi
EOF
}

later_asked() {
	rm -f "$WORK/conf/at-end.cli"
	sent=$(asked "$1")
	[ -f "$WORK/conf/at-end.cli" ] && [ ! -s "$WORK/conf/at-end.cli" ] && ! grep -q scan_ssid "$WORK/conf/at-end.conf" &&
		echo "later $sent"
}

lasted() {
	read -r first _ < "$WORK/conf/uptime"
	asked "$1" > /dev/null
	read -r last _ < "$WORK/conf/uptime"
	echo $((${last%.*} - ${first%.*}))
}

early_lease_tests() {
	wifi_case
	printf 'network={\n\tssid="new"\n}\n' > "$main"
	printf 'network={\n\tssid="old"\n}\n' > "$kept"
	mkdir -p "$WORK/conf/conf-proc"
	echo udhcpc > "$WORK/conf/conf-proc/4242"
	echo 4242 > "$WORK/conf/run/udhcpc.pid"
	printf 'id=1\nssid=old\nwpa_state=COMPLETED\n' > "$WORK/conf/old"
	printf 'id=0\nssid=new\nwpa_state=COMPLETED\n' > "$WORK/conf/own"
	for delay in 0 10 400 790 800 810; do
		cp "$WORK/conf/old" "$WORK/conf/status"
		: > "$WORK/conf/holding"
		if [ "$delay" = 0 ]; then
			cp "$WORK/conf/own" "$WORK/conf/after-dhcp"
		else
			ending "$delay" "cp '$WORK/conf/own' '$WORK/conf/status'"
		fi
		requested=$(asked "$1")
		check "$2: one renewal for a move at $delay cs" "$(printf '%s\n' "$requested" | grep -c '^kill -USR1 4242$')" 1
		check "$2: the renewal at $delay cs holds the lock" "$(grep '^killed' "$WORK/conf/holding")" "killed held"
		[ "$delay" -gt 800 ] || check "$2: no search for an early move at $delay cs" "$requested" "kill -USR1 4242"
	done
	rm "$WORK/conf/holding"
	check "$2: staying on the configured network needs no renewal" "$(asked "$1")" ""

	for cause in reverted silent missing duplicate changed trial publish unknown same stale; do
		cp "$WORK/conf/old" "$WORK/conf/status"
		cp "$WORK/conf/own" "$WORK/conf/after-dhcp"
		case "$cause" in
		reverted) cp "$WORK/conf/old" "$WORK/conf/locked" ;;
		silent) : > "$WORK/conf/locked" ;;
		missing) printf 'ssid=new\nwpa_state=COMPLETED\n' > "$WORK/conf/locked" ;;
		duplicate) cat "$WORK/conf/own" "$WORK/conf/own" > "$WORK/conf/locked" ;;
		changed) echo changed > "$WORK/conf/replaced" ;;
		trial) touch "$WORK/conf/run/improv-restore" ;;
		publish) touch "$WORK/conf/run/improv-publish" ;;
		unknown) printf 'id=2\nssid=other\nwpa_state=COMPLETED\n' > "$WORK/conf/status" ;;
		same) printf 'id=1\nssid=new\nwpa_state=COMPLETED\n' > "$WORK/conf/status" ;;
		stale) echo other > "$WORK/conf/conf-proc/4242" ;;
		esac
		check "$2: no early action for $cause" "$(asked "$1")" ""
		[ "$cause" != missing ] || check "$2: a missing id at confirmation preserves both positions" "$(grep '^quick=' "$WORK/conf/run/names")" "quick=-1-0"
		rm -f "$WORK/conf/locked" "$WORK/conf/run/improv-restore" "$WORK/conf/run/improv-publish"
	done
	echo udhcpc > "$WORK/conf/conf-proc/4242"
	cp "$WORK/conf/old" "$WORK/conf/status"
	cp "$WORK/conf/own" "$WORK/conf/after-dhcp"
	touch "$WORK/conf/held"
	ending 200 'flock -u 8'
	check "$2: a busy lock delays the one renewal" "$(later_asked "$1")" "later kill -USR1 4242"
	rm "$WORK/conf/held"
}

search_tests() {
	wifi_case
	printf 'network={\n\tssid="new"\n}\n' > "$main"
	printf 'network={\n\tssid="old"\n}\n' > "$kept"
	all="set_network 0 scan_ssid 1
set_network 1 scan_ssid 1"
	configured="set_network 0 scan_ssid 1
scan"

	printf 'id=1\nwpa_state=COMPLETED\n' > "$WORK/conf/status"
	echo wpa_state=SCANNING > "$WORK/conf/locked"
	check "$2: nothing joined under the lock asks for every name" "$(asked "$1")" "$all"

	echo wpa_state=SCANNING > "$WORK/conf/after-dhcp"
	printf 'id=1\nwpa_state=COMPLETED\n' > "$WORK/conf/locked"
	check "$2: a fallback network under the lock asks for the configured names" "$(asked "$1")" "$configured"

	printf 'id=1\nwpa_state=COMPLETED\n' > "$WORK/conf/status"
	echo > "$WORK/conf/locked"
	ending 1500 "rm '$WORK/conf/locked'"
	check "$2: a silent status under the lock is asked again" "$(later_asked "$1")" "later $configured"
	rm -f "$WORK/conf/locked" "$WORK/conf/ends"

	mkdir -p "$WORK/conf/late"
	cat > "$WORK/conf/late/sha256sum" << EOF
#!/bin/sh
"$(PATH="$1:$PATH" command -v sha256sum)" "\$@"
[ ! -e "$WORK/conf/published" ] || ! grep -qsx udhcpc "$WORK/conf/calls" || mv "$WORK/conf/published" "$WORK/conf/run/wpa_supplicant.conf"
EOF
	chmod 0755 "$WORK/conf/late/sha256sum"
	echo wpa_state=SCANNING > "$WORK/conf/status"
	printf 'network={\n\tssid="chosen"\n}\n# end\n' > "$WORK/conf/published"
	asked "$WORK/conf/late:$1" > /dev/null
	check "$2: a record never describes a file published after it was compared" "$(recorded)" none
	rm -f "$WORK/conf/published"

	printf 'network={\n\tssid="new"\n}\nnetwork={\n\tssid="new2"\n}\n' > "$main"
	printf 'id=2\nwpa_state=COMPLETED\n' > "$WORK/conf/status"
	printf 'network={\n\tssid="chosen"\n}\n# end\n' > "$WORK/conf/swap"
	check "$2: the search ends once the runtime file is someone else's" "$(asked "$1")" "set_network 0 scan_ssid 1"
	rm -f "$WORK/conf/swap"

	printf 'network={\n\tssid="new"\n}\n' > "$main"
	printf 'id=1\nwpa_state=COMPLETED\n' > "$WORK/conf/status"
	mkdir -p "$WORK/conf/count"
	cat > "$WORK/conf/count/flock" << EOF
#!/bin/sh
echo "\$*" >> "$WORK/conf/flocks"
exec "$(PATH="$WORK/conf/bin:$1:$PATH" command -v flock)" "\$@"
EOF
	chmod 0755 "$WORK/conf/count/flock"
	rm -f "$WORK/conf/flocks"
	asked "$WORK/conf/count:$1" > /dev/null
	check "$2: waiting for the own network takes no lock" "$(grep -cx -- '-n 9' "$WORK/conf/flocks")" 2

	quick=$(lasted "$1")
	: > "$WORK/conf/held"
	ending 3700 "flock -u 8"
	busy=$(lasted "$1")
	rm -f "$WORK/conf/held" "$WORK/conf/ends"
	echo "     $2: the start lasts $quick s, with a busy lock $busy s"
	check "$2: a busy lock adds at most the probe window to the start" "$((busy - quick > 20 && busy - quick <= 30))" 1

	echo SLOW > "$WORK/conf/reply.set_network"
	rm -f "$WORK/conf/flocks"
	check "$2: after a slow request the search waits for the next hold" "$(asked "$WORK/conf/count:$1") $(grep -cx -- '-n 9' "$WORK/conf/flocks")" "set_network 0 scan_ssid 1
scan 3"
	rm -f "$WORK/conf/reply.set_network"

	mkdir -p "$WORK/conf/conf-proc"
	echo udhcpc > "$WORK/conf/conf-proc/4242"
	echo 4242 > "$WORK/conf/run/udhcpc.pid"
	printf 'id=0\nwpa_state=COMPLETED\n' > "$WORK/conf/next"
	: > "$WORK/conf/holding"
	asked "$1" > /dev/null
	check "$2: the new address is asked for under the lock" "$(grep '^killed' "$WORK/conf/holding")" "killed held"
	rm "$WORK/conf/holding"

	printf 'id=1\nwpa_state=COMPLETED\n' > "$WORK/conf/status"
	printf 'id=0\nwpa_state=COMPLETED\n' > "$WORK/conf/locked"
	check "$2: a move to the configured network first seen under the lock asks for a new address" "$(asked "$1")" "kill -USR1 4242"
	rm -f "$WORK/conf/locked"

	mkdir -p "$WORK/conf/nosum"
	printf '#!/bin/sh\nexit 1\n' > "$WORK/conf/nosum/sha256sum"
	chmod 0755 "$WORK/conf/nosum/sha256sum"
	printf 'id=1\nwpa_state=COMPLETED\n' > "$WORK/conf/status"
	check "$2: without a checksum the runtime file is not rewritten after DHCP" "$(asked "$WORK/conf/nosum:$1")" ""
	echo wpa_state=SCANNING > "$WORK/conf/status"
	asked "$WORK/conf/nosum:$1" > /dev/null
	check "$2: without a checksum there is no record" "$(find "$WORK/conf/run" -name 'names*' | wc -l | tr -d ' ')" 0

	printf 'id=1\nwpa_state=COMPLETED\n' > "$WORK/conf/status"
	printf 'id=0\nwpa_state=COMPLETED\n' > "$WORK/conf/own-status"
	ending 1500 ": > '$WORK/conf/run/improv-restore'; cp '$WORK/conf/own-status' '$WORK/conf/status'"
	check "$2: no new address is asked for beside Improv" "$(asked "$1" | grep -c kill)" 0
	rm -f "$WORK/conf/ends" "$WORK/conf/run/improv-restore" "$WORK/conf/run/udhcpc.pid"
}

record_tests() {
	wifi_case
	printf 'network={\n\tssid="new"\n}\n' > "$main"
	printf 'network={\n\tssid="old"\n}\n' > "$kept"

	printf 'id=1\nwpa_state=COMPLETED\n' > "$WORK/conf/status"
	asked "$1" > /dev/null
	check "$2: the names turned on after DHCP are recorded" "$(recorded)" "1/0"

	echo wpa_state=SCANNING > "$WORK/conf/status"
	asked "$1" > /dev/null
	check "$2: the names turned on before DHCP are recorded" "$(recorded)" "1/0 1"

	printf 'network={\n\tssid="a"\n}\nnetwork={\n\tssid="named"\n\tscan_ssid=1\n}\nnetwork={\n\tssid="shy"\n\tscan_ssid=0\n}\n' > "$main"
	rm "$kept"
	asked "$1" > /dev/null
	check "$2: a network with its own scan_ssid is not recorded" "$(recorded)" "3/0"

	printf 'network={\n\tssid="shown"\n}\nnetwork={\n\tssid="hidden"\n}\n' > "$main"
	printf 'id=0\nwpa_state=COMPLETED\n' > "$WORK/conf/status"
	check "$2: a quick join records both positions without turning on any name" \
		"$(asked "$1")$(grep -c scan_ssid "$WORK/conf/run/wpa_supplicant.conf") $(recorded)" "0 2/0 1"
	check "$2: the first joined position survives a loss before the service starts" "$(grep '^quick=' "$WORK/conf/run/names")" "quick=-0"

	check "$2: the quick record includes the start time in centiseconds" "$(grep -cE '^generation=[1-9][0-9]+$' "$WORK/conf/run/names")" 1
	before=$(sed -n 's/^generation=//p' "$WORK/conf/run/names")
	echo '5000.37 0' > "$WORK/conf/uptime"
	asked "$1" > /dev/null
	check "$2: an identical quick start gets a new generation" "$(sed -n 's/^generation=//p' "$WORK/conf/run/names")" 500037
	check "$2: the generation changed" "$([ "$before" != 500037 ] && echo yes)" yes

	printf 'network={\n\tssid="off"\n\tscan_ssid=0\n}\nnetwork={\n\tssid="on"\n\tscan_ssid=1\n}\n' > "$main"
	printf 'network={\n\tssid="other"\n}\n' > "$kept"
	asked "$1" > /dev/null
	check "$2: a quick join keeps the fallback position and skips both explicit choices" "$(recorded)" "2/2"
	printf 'id=2\nwpa_state=COMPLETED\n' > "$WORK/conf/status"
	printf 'id=0\nwpa_state=COMPLETED\n' > "$WORK/conf/after-dhcp"
	asked "$1" > /dev/null
	check "$2: both positions seen across DHCP are kept" "$(grep '^quick=' "$WORK/conf/run/names")" "quick=-2-0"
	rm "$kept"
	printf 'network={\n\tssid="shown"\n}\nnetwork={\n\tssid="hidden"\n}\n' > "$main"

	echo wpa_state=SCANNING > "$WORK/conf/status"
	printf 'network={\n\tssid="stored"\n}\n' > "$WORK/conf/replaced"
	asked "$1" > /dev/null
	check "$2: no record of a runtime file that someone else replaced" "$(recorded) $(find "$WORK/conf/run" -name 'names*' | wc -l | tr -d ' ')" "none 0"

	mkdir -p "$WORK/conf/norecord"
	printf '#!/bin/sh\ncase $2 in */names) exit 1 ;; esac\nexec /bin/mv "$@"\n' > "$WORK/conf/norecord/mv"
	chmod 0755 "$WORK/conf/norecord/mv"
	echo wpa_state=SCANNING > "$WORK/conf/status"
	asked "$WORK/conf/norecord:$1" > /dev/null
	check "$2: a record that cannot be published leaves nothing behind" "$(find "$WORK/conf/run" -name 'names*' | wc -l | tr -d ' ')" 0

	printf 'id=1\nwpa_state=COMPLETED\n' > "$WORK/conf/status"
	printf 'network={\n\tssid="old"\n}\n' > "$kept"
	printf 'network={\n\tssid="new"\n}\n' > "$main"
	echo '! grep -qsx udhcpc calls || exit 0' > "$WORK/conf/ends"
	asked "$1" > /dev/null
	check "$2: a start that is cut short leaves no record" "$(recorded)" none
	rm "$WORK/conf/ends"

	mkdir -p "$WORK/conf/conf-proc"
	printf '#!/bin/sh\nexit 0\n' > "$WORK/conf/bin/start-stop-daemon"
	chmod 0755 "$WORK/conf/bin/start-stop-daemon"
	for verb in start stop; do
		asked "$1" > /dev/null
		(cd "$WORK/conf" && PATH="$WORK/conf/bin:$PATH" $SHELL_UNDER_TEST -uc ". ./lib; connect() { :; }; $verb; wait" > /dev/null 2>&1)
		check "$2: $verb removes the record" "$(recorded)" none
	done

	asked_after="set_network 0 scan_ssid 1
scan"
	printf 'id=1\nwpa_state=COMPLETED\n' > "$WORK/conf/status"

	: > "$WORK/conf/held"
	ending 1500 "flock -u 8"
	check "$2: after DHCP nothing changes while the lock is busy, and it is tried again" "$(later_asked "$1")" "later $asked_after"
	rm "$WORK/conf/held"

	for marker in improv-restore improv-publish; do
		: > "$WORK/conf/run/$marker"
		ending 1500 "rm '$WORK/conf/run/$marker'"
		check "$2: after DHCP nothing changes while $marker is there" "$(later_asked "$1")" "later $asked_after"
	done

	printf 'id=0\nwpa_state=COMPLETED\n' > "$WORK/conf/locked"
	ending 1500 "rm '$WORK/conf/locked'"
	asked "$1" > "$WORK/conf/sent"
	check "$2: after DHCP the status read under the lock decides" \
		"$(cat "$WORK/conf/sent")$(grep -c scan_ssid "$WORK/conf/run/wpa_supplicant.conf")" 0
	rm -f "$WORK/conf/locked" "$WORK/conf/ends"

	printf 'network={\n\tssid="chosen"\n}\n# end\n' > "$WORK/conf/replaced"
	cp "$WORK/conf/replaced" "$WORK/conf/published"
	asked "$1" > "$WORK/conf/sent"
	check "$2: a file replaced during DHCP is left alone" \
		"$(cat "$WORK/conf/sent" "$WORK/conf/run/wpa_supplicant.conf") $(recorded)" "$(cat "$WORK/conf/published") none"

	mkdir -p "$WORK/conf/race"
	cat > "$WORK/conf/race/awk" << EOF
#!/bin/sh
[ ! -e "$WORK/conf/armed" ] || ! flock -n "$WORK/conf/run/recover.lock" cp "$WORK/conf/published" "$WORK/conf/run/wpa_supplicant.conf" ||
	rm "$WORK/conf/armed"
exec "$(PATH="$1:$PATH" command -v awk)" "\$@"
EOF
	chmod 0755 "$WORK/conf/race/awk"
	printf 'network={\n\tssid="chosen"\n}\n# end\n' > "$WORK/conf/published"
	: > "$WORK/conf/publish"
	asked "$WORK/conf/race:$1" > /dev/null
	[ ! -e "$WORK/conf/armed" ] || cp "$WORK/conf/published" "$WORK/conf/run/wpa_supplicant.conf"
	check "$2: a file published by Improv is never replaced" \
		"$(cat "$WORK/conf/run/wpa_supplicant.conf")" "$(cat "$WORK/conf/published")"
	rm -f "$WORK/conf/armed"

	: > "$WORK/conf/holding"
	asked "$1" > /dev/null
	check "$2: the lock is held for each request and free in every pause" "$(sort -u "$WORK/conf/holding")" "held
slept free"
	check "$2: the lock is free afterwards" \
		"$(cd "$WORK/conf" && PATH="$WORK/conf/bin:$PATH" flock -n run/recover.lock echo free)" free
	rm "$WORK/conf/holding"

	: > "$WORK/conf/hang"
	rm -f "$WORK/conf/hanging"
	(
		cd "$WORK/conf" || exit 1
		rm -f calls
		read -r up _ < uptime
		up=${up%.*}${up#*.}
		echo $((up + 100000)) > until
		PATH="$1:$WORK/conf/bin:$PATH"
		$SHELL_UNDER_TEST -uc '. ./lib; connect' > /dev/null 2>&1 &
		pid=$!
		tries=0
		until [ -e hanging ] || [ "$tries" -ge 100 ]; do
			tries=$((tries + 1))
			/bin/sleep 0.1
		done
		kill "$pid"
		wait "$pid"
		echo "$([ -e hanging ] && echo hung) $(flock -n run/recover.lock echo free)" > ended
	) 2> /dev/null
	check "$2: a start killed during a request leaves the lock free" "$(cat "$WORK/conf/ended")" "hung free"
	rm "$WORK/conf/hang"
}

improv() {
	(
		cd "$WORK/improv" || exit 1
		$SHELL_UNDER_TEST ./service start > /dev/null 2>&1
		echo "exit $?"
		cat calls 2> /dev/null
	)
}

improv_case() {
	rm -rf "$WORK/improv"
	mkdir -p "$WORK/improv/bin" "$WORK/improv/chosen" "$WORK/improv/run"
	printf 'normal\000' > "$WORK/improv/chosen/opendot,boot-reason"
	printf '\000\000\000\000' > "$WORK/improv/chosen/opendot,trial"
	printf 'a\000' > "$WORK/improv/chosen/opendot,slot"
	printf '#!/bin/sh\nexec sleep 0.05\n' > "$WORK/improv/bin/usleep"
	cat > "$WORK/improv/exe" << EOF
#!/bin/sh
echo "\$*" >> "$WORK/improv/calls"
[ "\$1" != --check-store ] || [ -e "$WORK/improv/store-ok" ]
EOF
	chmod 0755 "$WORK/improv/bin/usleep" "$WORK/improv/exe"
	sed -e "s|^export PATH=.*|export PATH=$WORK/improv/bin:/bin:/usr/bin|" \
		-e "s|^exe=.*|exe=$WORK/improv/exe|" \
		-e "s|^dir=.*|dir=$WORK/improv/run/improv|" \
		-e "s|^chosen=.*|chosen=$WORK/improv/chosen|" \
		-e "s|^state=.*|state=$WORK/improv/run/data-state|" \
		-e "s|^data_init=.*|data_init=$WORK/improv/data-init|" "$BOARD/S43opendot-improv" > "$WORK/improv/service"
	: > "$WORK/improv/data-init"
}

improv_tests() {
	improv_case
	check "Improv does not look at the store without a userdata state" "$(improv)" "exit 0"
	improv_case
	rm "$WORK/improv/data-init"
	check "Improv looks at the store in an image without the userdata service" "$(improv)" "exit 0
--check-store"
	for state in pending "read-only: stopped" "read-only: the last boot ended abnormally" "persistent: did not stop" \
		"unavailable: stage 1 left userdata alone" "unavailable: userdata is marked as not mounting" persistent2 ""; do
		improv_case
		: > "$WORK/improv/store-ok"
		printf '%s\n' "$state" > "$WORK/improv/run/data-state"
		check "Improv does not start in the state '$state'" "$(improv)" "exit 0"
	done
	improv_case
	: > "$WORK/improv/store-ok"
	printf 'persistent\nread-only: stopped\n' > "$WORK/improv/run/data-state"
	check "Improv does not start on a state of two lines" "$(improv)" "exit 0"
	improv_case
	echo persistent > "$WORK/improv/run/data-state"
	check "Improv checks the store in the state persistent and stays off when the check fails" "$(improv)" "exit 0
--check-store"
	improv_case
	: > "$WORK/improv/store-ok"
	echo persistent > "$WORK/improv/run/data-state"
	check "Improv starts its service in the state persistent with a usable store" "$(improv)" "exit 1
--check-store
--managed"
	improv_case
	: > "$WORK/improv/store-ok"
	echo persistent > "$WORK/improv/run/data-state"
	printf 'trial\000' > "$WORK/improv/chosen/opendot,boot-reason"
	check "Improv does not start outside a normal boot" "$(improv)" "exit 0"
}

mkdir -p "$WORK/host"
conf_tests "$WORK/host" "the host awk"
probe_tests "$WORK/host" "the host awk"
if command -v busybox > /dev/null 2>&1; then
	mkdir -p "$WORK/busybox"
	ln -s "$(command -v busybox)" "$WORK/busybox/awk"
	conf_tests "$WORK/busybox" "busybox awk"
	probe_tests "$WORK/busybox" "busybox awk"
fi
improv_tests

echo "$TESTS checks, $FAILS failed ($SHELL_UNDER_TEST)"
[ "$FAILS" = 0 ]
