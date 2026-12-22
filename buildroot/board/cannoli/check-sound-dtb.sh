#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
set -eu

usage() {
	echo "usage: $0 DTC DTB [--playback-disabled]" >&2
	exit 2
}

playback=1
case $# in
2) ;;
3)
	[ "$3" = --playback-disabled ] || usage
	playback=0
	;;
*) usage ;;
esac
dtc=$1
dtb=$2

case "$dtc" in
*/*) fdtget=${dtc%/*}/fdtget ;;
*) fdtget=fdtget ;;
esac

require() {
	actual=$("$fdtget" -t "$1" "$dtb" "$2" "$3") || exit 1
	[ "$actual" = "$4" ] || {
		echo "$dtb $2 $3 expected '$4', got '$actual'" >&2
		exit 1
	}
}

phandle() {
	handle=$("$fdtget" -t u "$dtb" "$1" phandle) || exit 1
	[ "$handle" -gt 0 ] && [ "$handle" -lt 4294967295 ] || exit 1
	printf '%s' "$handle"
}

amp=/soc/i2c@11007000/amplifier@38
chip=$(phandle "$amp")
pio=$(phandle /soc/pinctrl@10005000)
sound_card=$(phandle /sound)
require s "$amp" compatible adi,max98396
require u "$amp" reg 56
require u "$amp" reset-gpios "$pio 46 1"
require s "$amp" adi,dmon-stuck-enable ""
require u "$amp" adi,dmon-stuck-threshold-bits 9
require s "$amp" adi,dmon-magnitude-enable ""
require u "$amp" adi,dmon-magnitude-threshold-bits 5
require u "$amp" adi,dmon-duration-ms 256
require u /cannoli-board amp-reset-gpios "$pio 46 0"
require u /cannoli-board amp-max98396 "$chip"
require u /cannoli-board sound-card "$sound_card"
require u /sound mediatek,etdm2-out-audio-codec "$chip"
require s /sound mediatek,etdm2-out-codec-dai-name max98396-aif1

dts=$("$dtc" -q -I dtb -O dts "$dtb")
sound=$(printf '%s\n' "$dts" | awk '
	/^\tsound \{$/ { in_sound = 1; next }
	in_sound && /^\t\};$/ { exit }
	in_sound { sub(/^[ \t]+/, ""); gsub(/\\0/, "\", \""); print }
')
[ -n "$sound" ] || { echo "$dtb has no /sound" >&2; exit 1; }

status=0
for entry in \
	'opendot,control-names = "Digital Volume", "Speaker Volume", "Safe Mode Switch", "Ramp Up Switch", "Ramp Down Switch";' \
	'opendot,control-initial = <0x00 0x00 0x01 0x01 0x01>;' \
	'opendot,control-max = <0x43 0x01 0x01 0x01 0x01>;' \
	'opendot,amp-registers = <0x21ff 0xff 0x41 0x20af 0x01 0x00 0x210f 0x01 0x00>;'; do
	printf '%s\n' "$sound" | grep -qxF "$entry" || { echo "$dtb /sound lacks $entry" >&2; status=1; }
done
found=$(printf '%s\n' "$dts" | grep -c 'opendot,playback-enabled' || true)
if [ "$found" != "$playback" ]; then
	echo "$dtb has $found playback properties, expected $playback" >&2
	status=1
elif [ "$playback" = 1 ] && {
	! "$fdtget" -p "$dtb" /sound | grep -qxF 'opendot,playback-enabled' ||
		! printf '%s\n' "$sound" | grep -qxF 'opendot,playback-enabled;'
}; then
	echo "$dtb /sound lacks an empty opendot,playback-enabled" >&2
	status=1
fi
exit $status
