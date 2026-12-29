#!/bin/sh
set -u

ROOT=$(cd "$(dirname "$0")/.." && pwd)
SCRIPT=$ROOT/buildroot/board/cannoli/rootfs-overlay/etc/init.d/S41wifi
SHELL_UNDER_TEST=${SHELL_UNDER_TEST:-sh}
BUSYBOX=${BUSYBOX:-$(command -v busybox || true)}
FAILS=0
TESTS=0

WORK=$(mktemp -d "${TMPDIR:-/tmp}/wifi-mac-test.XXXXXX")
trap 'rm -rf "${WORK:?}"' EXIT

FACTORY=00005e005310
KEPT=02005e005330

colons() {
	echo "$1" | sed 's/../&:/g; s/:$//'
}

DRIVER=$(colons 02005e005340)

prepare() {
	rm -rf "${WORK:?}/t"
	T=$WORK/t
	mkdir -p "$T/bin" "$T/run" "$T/net/wlan0" "$T/proc" "$T/dt" "$T/etc"
	sed -e '/^case "\$1" in$/,$d' \
		-e "s|^KEPT_MAC=.*|KEPT_MAC=$T/etc/wlan-mac|" \
		-e "s|^RUN=.*|RUN=$T/run|" \
		-e "s|/sys/class/net|$T/net|g" \
		-e "s|/proc/idme|$T/proc|g" \
		-e "s|/sys/firmware/devicetree/base/idme|$T/dt|g" \
		-e "s|/dev/kmsg|$T/kmsg|g" "$SCRIPT" > "$T/lib"
	echo set_mac >> "$T/lib"
	echo "$DRIVER" > "$T/net/wlan0/address"
	cat > "$T/bin/ip" <<EOF
#!/bin/sh
if [ "\$4" = address ]; then
	echo "\$5" > "$T/net/wlan0/address"
fi
EOF
	printf '#!/bin/sh\n' > "$T/bin/sleep"
	chmod 0755 "$T/bin/ip" "$T/bin/sleep"
	if [ "$TOOLS" = busybox ]; then
		for name in tr grep sed cat; do
			ln -s "$BUSYBOX" "$T/bin/$name"
		done
	fi
}

settle() {
	: > "$T/kmsg"
	PATH=$T/bin:$PATH $SHELL_UNDER_TEST "$T/lib" 2> "$T/stderr"
	address=$(cat "$T/net/wlan0/address")
	log=$(cat "$T/kmsg" "$T/run/wifi.log" "$T/stderr" 2> /dev/null)
}

check() {
	settle
	TESTS=$((TESTS + 1))
	reason=
	[ "$address" = "$2" ] || reason="address $address, expected $2"
	echo "$log" | grep -qF "$3" || reason="$reason; the log does not say '$3'"
	! echo "$log" | tr -d ':' | grep -Eiq '[0-9a-f]{12}' || reason="$reason; the log shows an address"
	if [ -z "$reason" ]; then
		echo "ok   $TOOLS: $1"
	else
		FAILS=$((FAILS + 1))
		echo "FAIL $TOOLS: $1: $reason"
		echo "$log" | sed 's/^/     /'
	fi
}

kept() {
	printf '%s\n' "$1" > "$T/etc/wlan-mac"
}

cases() {
	prepare; printf '%s\000' "$FACTORY" > "$T/proc/mac_addr"; kept "$(colons $KEPT)"
	check "/proc/idme comes first" "$(colons $FACTORY)" "from $T/proc/mac_addr"
	prepare; mkdir "$T/dt/mac_addr"; printf '%s\000' "$FACTORY" > "$T/dt/mac_addr/value"; kept "$KEPT"
	check "the device tree comes before the kept address" "$(colons $FACTORY)" "from $T/dt/mac_addr/value"
	prepare; kept "$(colons $KEPT)"
	check "a kept address is used when IDME gives none" "$(colons $KEPT)" "from $T/etc/wlan-mac"
	prepare
	check "no source leaves the driver's address" "$DRIVER" "none kept; keeping the driver's"
	for bad in 000000000000 ffffffffffff 01005e005310 03005e005310 00005e00531 00005e0053100 00005e00531g ''; do
		prepare; echo "$bad" > "$T/proc/mac_addr"; kept "$KEPT"
		check "/proc/idme with '$bad' is passed over" "$(colons $KEPT)" "from $T/etc/wlan-mac"
		prepare; kept "$bad"
		check "a kept '$bad' is passed over" "$DRIVER" "none kept; keeping the driver's"
	done
	prepare; kept 02005E00531A
	check "capital letters are accepted" "$(colons 02005e00531a)" "from $T/etc/wlan-mac"
}

[ -x "$BUSYBOX" ] || { echo "the test needs BusyBox" >&2; exit 1; }
for TOOLS in host busybox; do
	cases
done
echo "$((TESTS - FAILS)) of $TESTS passed"
[ "$FAILS" = 0 ] && [ "$TESTS" -gt 0 ]
