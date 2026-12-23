#!/bin/sh
set -eu

[ "$#" -eq 3 ] || exit 2
case "$1" in
record|check) ;;
*) exit 2 ;;
esac
export LC_ALL=C
linux=$(cd "$2" && pwd)
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"
board=board/cannoli
echo64=$board/echo64/patches/mt8519-612
stamp=$linux/.opendot-linux-inputs
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
trap 'exit 1' HUP INT TERM

fail() {
	echo "OpenDot Linux inputs: $1. Run tools/build-image.sh linux-dirclean and rebuild." >&2
	exit 1
}

for file in patches/linux/*.patch; do
	printf '%s/%s\n' "$root" "$file"
done >"$work/patches"
mode=$1
fragments=$3
set -- "$board/linux.fragment" "$board/echo64/configs/mt8519-612-base.config" \
	patches/linux/linux.hash patches/linux/*.patch "$echo64"/[0-9][0-9][0-9][0-9]-*.patch \
	"$echo64/drivers" "$echo64/include" "$echo64/sound"

diag=${OPENDOT_MUTE_DIAG-0}
expected=$root/$board/linux.fragment
case "$diag" in
0) ;;
1)
	fragment=$(dirname "$root")/tools/micprobe/kernel/mute-diag.fragment
	expected="$expected $fragment"
	[ -f "$fragment" ] || fail "missing mute diagnostic fragment"
	set -- "$@" "$fragment"
	;;
*) fail "OPENDOT_MUTE_DIAG must be 0 or 1" ;;
esac
uboot_updates=${OPENDOT_UBOOT_UPDATES-0}
case "$uboot_updates" in
0) ;;
1)
	fragment=$root/$board/uboot-updates/linux.fragment
	expected="$expected $fragment"
	[ -f "$fragment" ] || fail "missing U-Boot update fragment"
	set -- "$@" "$fragment"
	;;
*) fail "OPENDOT_UBOOT_UPDATES must be 0 or 1" ;;
esac
writable=${OPENDOT_WRITABLE_DATA-0}
case "$writable" in
0) ;;
1)
	fragment=$root/$board/writable-data/linux.fragment
	expected="$expected $fragment"
	[ -f "$fragment" ] || fail "missing writable data fragment"
	set -- "$@" "$fragment"
	;;
*) fail "OPENDOT_WRITABLE_DATA must be 0 or 1" ;;
esac
[ "$fragments" = "$expected" ] || fail "unexpected Linux configuration fragments"

find "$@" ! -type d ! -type f -print >"$work/unsupported"
[ ! -s "$work/unsupported" ] || fail "expected regular input files"
find "$@" -type f -print0 >"$work/files"
[ -s "$work/files" ] || fail "no inputs found"
sort -z "$work/files" >"$work/sorted"
printf 'OPENDOT_MUTE_DIAG=%s\nOPENDOT_WRITABLE_DATA=%s\nOPENDOT_UBOOT_UPDATES=%s\n' "$diag" "$writable" "$uboot_updates" >"$work/current"
xargs -0 -r sha256sum -- <"$work/sorted" >>"$work/current"
if [ "$mode" = record ]; then
	mv -T "$work/current" "$stamp"
else
	[ -f "$stamp" ] && [ ! -L "$stamp" ] && cmp -s "$stamp" "$work/current" ||
		fail "missing or changed driver, patch or configuration"
	cmp -s "$work/patches" "$linux/.applied_patches_list" ||
		fail "the applied patches differ from the expected series"
fi
