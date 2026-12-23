#!/bin/sh
set -eu

root=$(cd "$(dirname "$0")/.." && pwd)
board=buildroot/board/cannoli
dtc=${DTC:-dtc}
work=$(mktemp -d "${TMPDIR:-/tmp}/sensor-patches.XXXXXX")
trap 'rm -rf "${work:?}"' EXIT
fails=0
patches="room-temp/dts-mt8519-amazon-cannoli-add-board-thermistors.patch accelerometer/dts-mt8519-amazon-cannoli-add-the-accelerometer.patch"

mkdir -p "$work/$board"
cp -R "$root/$board/echo64" "$root/$board"/mt8519-*.dts "$work/$board/"

report() {
	if [ "$1" = 0 ]; then
		echo "ok   $2"
	else
		echo "FAIL $2"
		cat "$work/log"
		fails=1
	fi
}

for patch in $patches; do
	status=0
	(cd "$work" && patch -p1 -F0 --batch --forward) <"$root/$board/$patch" >"$work/log" 2>&1 || status=1
	! grep -qE 'offset|fuzz' "$work/log" || status=1
	report "$status" "$patch applies exactly"
	for tree in ro ram; do
		status=0
		"$dtc" -W no-unique_unit_address -W unique_unit_address_if_enabled \
			-I dts -O dtb -i "$work/$board/echo64/dts" -i "$work/$board" \
			-o "$work/out.dtb" "$work/$board/mt8519-amazon-cannoli-$tree.dts" 2>"$work/log" || status=1
		[ ! -s "$work/log" ] || status=1
		report "$status" "the $tree device tree compiles without a warning"
	done
done
exit "$fails"
