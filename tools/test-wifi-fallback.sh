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
	printf '#!/bin/sh\necho wpa_state=COMPLETED\n' > "$WORK/conf/bin/wpa_cli"
	chmod 0755 "$WORK/conf/bin"/*
	main=$WORK/conf/etc/wpa_supplicant.conf
	kept=$WORK/conf/etc/fallback.conf
}

connected() {
	(
		cd "$WORK/conf" || exit 1
		rm -f calls seen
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
	cat "$WORK/conf/run/wpa_supplicant.conf"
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
	check "$awk_name: the second start has the configuration alone" "$(cat "$WORK/conf/seen")" "$HEAD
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
if command -v busybox > /dev/null 2>&1; then
	mkdir -p "$WORK/busybox"
	ln -s "$(command -v busybox)" "$WORK/busybox/awk"
	conf_tests "$WORK/busybox" "busybox awk"
fi
improv_tests

echo "$TESTS checks, $FAILS failed ($SHELL_UNDER_TEST)"
[ "$FAILS" = 0 ]
