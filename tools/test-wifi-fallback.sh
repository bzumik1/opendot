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
	printf '#!/bin/sh\necho udhcpc >> "%s"\n' "$WORK/conf/calls" > "$WORK/conf/bin/udhcpc"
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
	if [ -e "$WORK/conf/replaced" ] && grep -qsx udhcpc "$WORK/conf/calls"; then
		mv "$WORK/conf/replaced" "$WORK/conf/run/wpa_supplicant.conf"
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
kill() { echo "kill \$*" >> "$WORK/conf/cli"; }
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
		rm -f calls seen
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

told() {
	: > "$WORK/conf/cli"
	connected "$1" > /dev/null
	cat "$WORK/conf/cli"
}

asked() {
	told "$1" | grep -v ' scan_ssid 0$'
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
	printf 'network={\n\tssid="a"\n}\nnetwork={\n\tssid="b"\n}\nnetwork={\n\tssid="named"\n\tscan_ssid=1\n}\nnetwork={\n\tssid="shy"\n\tscan_ssid=0\n}\n' > "$main"
	printf 'network={\n\tssid="old"\n}\n' > "$kept"
	echo wpa_state=SCANNING > "$WORK/conf/status"
	printf 'id=1\nwpa_state=COMPLETED\n' > "$WORK/conf/then"
	: > "$WORK/conf/times"
	echo 4242 > "$WORK/conf/run/connect.pid"
	check "$awk_name: once connected, only the other names that were added are taken back" "$(told "$awk_dir")" "set_network 0 scan_ssid 1
set_network 0 scan_ssid 0
set_network 4 scan_ssid 0"
	check "$awk_name: the runtime file then asks for the connected network and keeps the choices of the user" "$(runtime)" "$HEAD
network={
	ssid=\"a\"
}
network={
	ssid=\"b\"
	scan_ssid=1
}
network={
	ssid=\"named\"
	scan_ssid=1
}
network={
	ssid=\"shy\"
	scan_ssid=0
}
network={
	ssid=\"old\"
	priority=-1
}"
	check "$awk_name: the wait for it does not count as connecting" \
		"$(cat "$WORK/conf/run/names.pid") $([ -e "$WORK/conf/run/connect.pid" ] && echo connecting)" "4242 "
	rm -f "$WORK/conf/then" "$WORK/conf/run/names.pid"

	printf 'id=2\nwpa_state=COMPLETED\n' > "$WORK/conf/then"
	echo wpa_state=SCANNING > "$WORK/conf/status"
	: > "$WORK/conf/times"
	check "$awk_name: on a network the user named, every added name is taken back" "$(told "$awk_dir" | grep ' 0$')" "set_network 0 scan_ssid 0
set_network 1 scan_ssid 0
set_network 4 scan_ssid 0"
	rm -f "$WORK/conf/then"

	echo wpa_state=SCANNING > "$WORK/conf/status"
	printf 'id=1\nwpa_state=COMPLETED\n' > "$WORK/conf/later"
	check "$awk_name: a connection that comes after DHCP takes the names back" "$(told "$awk_dir" | grep ' 0$')" "set_network 0 scan_ssid 0
set_network 4 scan_ssid 0"

	echo wpa_state=SCANNING > "$WORK/conf/status"
	check "$awk_name: without a connection no name is taken back" "$(told "$awk_dir" | grep -c ' 0$')" 0

	echo wpa_state=SCANNING > "$WORK/conf/status"
	echo "'STATUS' command timed out." > "$WORK/conf/after-dhcp"
	check "$awk_name: without an answer to status no name is taken back" \
		"$(told "$awk_dir" | grep -c ' 0$') $(grep -c '	scan_ssid=1' "$WORK/conf/run/wpa_supplicant.conf")" "0 4"

	echo wpa_state=SCANNING > "$WORK/conf/status"
	printf 'id=1\nwpa_state=COMPLETED\n' > "$WORK/conf/then"
	: > "$WORK/conf/times"
	printf 'OK\nFAIL\n' > "$WORK/conf/reply.set_network"
	check "$awk_name: a name that is not taken back is tried again" "$(told "$awk_dir" | grep ' 0$')" "set_network 0 scan_ssid 0
set_network 4 scan_ssid 0
set_network 0 scan_ssid 0"
	rm -f "$WORK/conf/then" "$WORK/conf/reply.set_network" "$WORK/conf/reply.rest"

	echo wpa_state=SCANNING > "$WORK/conf/status"
	printf 'id=1\nwpa_state=COMPLETED\n' > "$WORK/conf/later"
	printf 'network={\n\tssid="stored"\n}\n' > "$WORK/conf/replaced"
	check "$awk_name: a runtime file replaced by someone else is left alone" \
		"$(told "$awk_dir" | grep -c ' 0$') $(cat "$WORK/conf/run/wpa_supplicant.conf")" "0 network={
	ssid=\"stored\"
}"

	printf 'network={\n\tssid="a"\n}\nnetwork={\n\tssid="b"\n}\n' > "$main"
	rm -f "$WORK/conf/later"
	for spare in "" old; do
		rm -f "$kept"
		[ -z "$spare" ] || printf 'network={\n\tssid="old"\n}\n' > "$kept"
		echo wpa_state=SCANNING > "$WORK/conf/status"
		printf 'TIMEOUT\nTIMEOUT\nTIMEOUT\nTIMEOUT\nTIMEOUT\nTIMEOUT\nTIMEOUT\nTIMEOUT\nTIMEOUT\nTIMEOUT\nTIMEOUT\nTIMEOUT\nTIMEOUT\nTIMEOUT\n' > "$WORK/conf/silence"
		: > "$WORK/conf/run/wifi.log"
		check "$awk_name: when the status stays silent until DHCP, one name is asked for and nothing else is sent${spare:+, also with fallback.conf}" \
			"$(told "$awk_dir")" "set_network 0 scan_ssid 1"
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
	check "$awk_name: when the file with the names cannot be published, no name is asked for" "$(told "$WORK/conf/fail:$awk_dir")" ""
	check "$awk_name: the file written at the start stays and DHCP starts" \
		"$(grep -c scan_ssid "$WORK/conf/run/wpa_supplicant.conf") $(grep -cx udhcpc "$WORK/conf/calls") $(find "$WORK/conf/run" -name 'wpa_supplicant.conf.*' | wc -l | tr -d ' ')" "0 1 0"

	rm -f "$WORK/conf/published" "$WORK/conf/later"
	echo 2 > "$WORK/conf/publishes"
	echo wpa_state=SCANNING > "$WORK/conf/status"
	printf 'id=1\nwpa_state=COMPLETED\n' > "$WORK/conf/then"
	: > "$WORK/conf/times"
	check "$awk_name: when the file without them cannot be published, the names stay in memory too" "$(told "$WORK/conf/fail:$awk_dir")" "set_network 0 scan_ssid 1"
	check "$awk_name: the file with the names stays then" "$(grep -c '	scan_ssid=1' "$WORK/conf/run/wpa_supplicant.conf")" 2
	rm -f "$WORK/conf/then"

	lock_tests "$awk_dir" "$awk_name"
}

WAITER='. ./lib
added="0 1" kept= own=2 link= heard= silent=0 deadline=0
exec 8>> run/recover.lock
[ ! -e held ] || flock -n 8
build_conf "" all
cp run/wpa_supplicant.conf named
[ ! -e publish ] || mv publish armed
forget_names
[ ! -e armed ] || flock -n run/recover.lock cp published run/wpa_supplicant.conf'

forgetting() {
	(
		cd "$WORK/conf" || exit 1
		: > cli
		rm -f at-end at-end.cli named
		read -r up _ < uptime
		up=${up%.*}${up#*.}
		echo $((up + 100000)) > until
		PATH="$1:$WORK/conf/bin:$PATH" $SHELL_UNDER_TEST -uc "$WAITER" > /dev/null 2>&1
		cat cli
	)
}

ending() {
	read -r up _ < "$WORK/conf/uptime"
	up=${up%.*}${up#*.}
	cat > "$WORK/conf/ends" << EOF
if [ \$up -ge $((up + 3000)) ]; then
	rm "$WORK/conf/ends"
	cp "$WORK/conf/cli" "$WORK/conf/at-end.cli"
	cp "$WORK/conf/run/wpa_supplicant.conf" "$WORK/conf/at-end"
	$1
fi
EOF
}

untouched() {
	[ -f "$WORK/conf/at-end" ] && cmp -s "$WORK/conf/named" "$WORK/conf/at-end" && [ ! -s "$WORK/conf/at-end.cli" ] &&
		echo untouched
}

lock_tests() {
	wifi_case
	printf 'network={\n\tssid="a"\n}\nnetwork={\n\tssid="b"\n}\n' > "$main"

	printf 'id=2\nwpa_state=COMPLETED\n' > "$WORK/conf/status"
	printf 'id=1\nwpa_state=COMPLETED\n' > "$WORK/conf/after"
	: > "$WORK/conf/held"
	: > "$WORK/conf/run/improv-restore"
	ending "mv '$WORK/conf/after' '$WORK/conf/status'; rm '$WORK/conf/run/improv-restore'; flock -u 8"
	sent=$(forgetting "$1")
	check "$2: no name is taken back while an Improv trial network is joined" "$(untouched)" untouched
	check "$2: after the failed trial the usual names are taken back" \
		"$sent $(grep -c '	scan_ssid=1' "$WORK/conf/run/wpa_supplicant.conf")" "set_network 0 scan_ssid 0 1"
	rm "$WORK/conf/held"

	for marker in improv-restore improv-publish; do
		: > "$WORK/conf/run/$marker"
		ending "rm '$WORK/conf/run/$marker'"
		sent=$(forgetting "$1")
		check "$2: nothing changes while $marker is there" "$(untouched) $sent" "untouched set_network 0 scan_ssid 0"
	done

	: > "$WORK/conf/held"
	ending "flock -u 8"
	sent=$(forgetting "$1")
	check "$2: nothing changes while the lock is busy, and it is tried again" "$(untouched) $sent" "untouched set_network 0 scan_ssid 0"
	rm "$WORK/conf/held"

	echo wpa_state=SCANNING > "$WORK/conf/locked"
	ending "rm '$WORK/conf/locked'"
	sent=$(forgetting "$1")
	check "$2: the status read under the lock decides" "$(untouched) $sent" "untouched set_network 0 scan_ssid 0"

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
	forgetting "$WORK/conf/race:$1" > /dev/null
	check "$2: a file published by Improv is never overwritten" "$(cat "$WORK/conf/run/wpa_supplicant.conf")" "$(cat "$WORK/conf/published")"
	rm -f "$WORK/conf/armed"

	: > "$WORK/conf/holding"
	forgetting "$1" > /dev/null
	check "$2: the lock is held for the request and free in every pause" "$(sort -u "$WORK/conf/holding")" "held
slept free"
	check "$2: the lock is free after the step ends" \
		"$(cd "$WORK/conf" && PATH="$WORK/conf/bin:$PATH" flock -n run/recover.lock echo free)" free
	rm "$WORK/conf/holding"

	: > "$WORK/conf/hang"
	rm -f "$WORK/conf/hanging"
	(
		cd "$WORK/conf" || exit 1
		PATH="$1:$WORK/conf/bin:$PATH"
		$SHELL_UNDER_TEST -uc "$WAITER" > /dev/null 2>&1 &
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
	check "$2: a waiter killed during a request leaves the lock free" "$(cat "$WORK/conf/ended")" "hung free"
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
