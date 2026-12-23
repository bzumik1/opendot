#!/bin/sh
set -eu
export LC_ALL=C

fail() {
	echo "post-image: $1. Run tools/build-image.sh linux-dirclean and rebuild." >&2
	exit 1
}

symbol=CONFIG_MTD_UBI_OPENDOT_GUARD_UBOOT
updates=${OPENDOT_UBOOT_UPDATES-0}
case "$updates" in
0) expected="# $symbol is not set" ;;
1)
	expected="$symbol=y"
	[ -r "$BR2_CONFIG" ] || fail "missing Buildroot configuration"
	if grep -qx BR2_PACKAGE_OPENDOT_STAGE1_STOCK_LOADER=y "$BR2_CONFIG"; then
		fail "OPENDOT_UBOOT_UPDATES requires OpenDot U-Boot"
	fi
	;;
*) fail "OPENDOT_UBOOT_UPDATES must be 0 or 1" ;;
esac
actual=$(sed -n "/^$symbol=/p; /^# $symbol /p" "$1")
[ "$actual" = "$expected" ] || fail "expected $expected in kernel .config"
[ -s "$2" ] || fail "missing kernel Image"
for text in opendot_uboot opendot_uboot_reserve opendot,uboot-build; do
	if grep -azxF "$text" "$2" >/dev/null; then
		found=1
	else
		[ "$?" = 1 ] || fail "cannot read kernel Image"
		found=0
	fi
	[ "$found" = "$updates" ] || fail "unexpected $text state in kernel Image"
done
