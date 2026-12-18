#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
set -eu

[ $# -eq 2 ] || { echo "usage: $0 DTC DTB" >&2; exit 2; }
dtc=$1
dtb=$2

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
if printf '%s\n' "$dts" | grep -q 'opendot,playback-enabled'; then
	echo "$dtb enables speaker playback" >&2
	status=1
fi
exit $status
