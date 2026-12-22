#!/bin/sh
set -eu

root=$(cd "$(dirname "$0")/.." && pwd)
board=$root/buildroot/board/cannoli
dtc=${DTC:-dtc}
work=$(mktemp -d "${TMPDIR:-/tmp}/dts-warnings.XXXXXX")
trap 'rm -rf "${work:?}"' EXIT
fails=0

compile() {
	"$dtc" -W no-unique_unit_address -W unique_unit_address_if_enabled \
		-I dts -O dtb -i "$board/echo64/dts" -i "$board" -o "$work/out.dtb" "$1" 2>"$work/log"
}

for dts in "$board"/mt8519-*.dts "$board"/echo64/dts/mt8519-*.dts; do
	if compile "$dts" && [ ! -s "$work/log" ]; then
		echo "ok   ${dts#"$root"/}"
	else
		echo "FAIL ${dts#"$root"/}"
		cat "$work/log"
		fails=1
	fi
done

cat "$board/mt8519-amazon-cannoli-ro.dts" >"$work/bad.dts"
echo '/ { button@0 { }; };' >>"$work/bad.dts"
if compile "$work/bad.dts" && grep -q unit_address_vs_reg "$work/log"; then
	echo "ok   a unit address without reg is reported"
else
	echo "FAIL a unit address without reg is not reported"
	fails=1
fi
exit "$fails"
