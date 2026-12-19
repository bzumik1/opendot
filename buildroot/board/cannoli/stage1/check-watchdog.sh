#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
set -eu

KCONFIG=$1
SYSTEM_MAP=$2
IMAGE=$3
OPEN_TIMEOUT=120

fail() {
	echo "check-watchdog: $*" >&2
	exit 1
}

address() {
	a=$(awk -v name="$1" '$3 == name { print $1 }' "$SYSTEM_MAP")
	[ "${#a}" -eq 16 ] || fail "$SYSTEM_MAP does not have exactly one $1"
	echo "0x${a#????????}"
}

image_value() {
	at=$(address "$1")
	offset=$(((at - text) & 0xffffffff))
	[ $((offset + $2)) -le "$size" ] || fail "$1 lies outside $IMAGE, so it starts as 0"
	od -An -v -tu1 -j "$offset" -N "$2" "$IMAGE" | awk '{ for (i = NF; i > 0; i--) n = n * 256 + $i } END { print n + 0 }'
}

for cfg in CONFIG_WATCHDOG=y CONFIG_MEDIATEK_WATCHDOG=y CONFIG_WATCHDOG_NOWAYOUT=y \
	CONFIG_WATCHDOG_HANDLE_BOOT_ENABLED=y "CONFIG_WATCHDOG_OPEN_TIMEOUT=$OPEN_TIMEOUT" CONFIG_CMDLINE_FORCE=y; do
	name=${cfg%%=*}
	found=$(grep -E "^(# )?${name}[= ]" "$KCONFIG") || fail "$KCONFIG has no $name, expected $cfg"
	[ "$found" = "$cfg" ] || fail "$KCONFIG has '$found', expected only $cfg"
done
! grep -q '^CONFIG_BOOT_CONFIG=y' "$KCONFIG" || fail "CONFIG_BOOT_CONFIG=y lets a boot config change the watchdog parameters"

[ "$(grep -c '^CONFIG_CMDLINE=' "$KCONFIG")" = 1 ] || fail "$KCONFIG does not have exactly one CONFIG_CMDLINE"
cmdline=$(sed -n 's/^CONFIG_CMDLINE=//p' "$KCONFIG" | tr -- - _)
case $cmdline in
*watchdog.* | *mtk_wdt.*) fail "the forced kernel command line sets a watchdog parameter: $cmdline" ;;
esac

size=$(($(wc -c < "$IMAGE")))
text=$(address _text)
value=$(image_value open_timeout 4)
[ "$value" = "$OPEN_TIMEOUT" ] || fail "open_timeout in $IMAGE is $value, expected $OPEN_TIMEOUT"
value=$(image_value handle_boot_enabled 1)
[ "$value" = 1 ] || fail "handle_boot_enabled in $IMAGE is $value, expected 1"
echo "check-watchdog: $IMAGE feeds a running watchdog for at most $OPEN_TIMEOUT s before userspace opens it"
