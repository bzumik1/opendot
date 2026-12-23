#!/bin/sh
set -eu
export LC_ALL=C

fail() {
	echo "post-image: $1. Run tools/build-image.sh linux-dirclean and rebuild." >&2
	exit 1
}

symbol=CONFIG_MTD_UBI_OPENDOT_GUARD_USERDATA
writable=${OPENDOT_WRITABLE_DATA-0}
case "$writable" in
0)
	expected="# $symbol is not set"
	tail=
	wrong=" userdata"
	;;
1)
	expected="$symbol=y"
	tail=" userdata"
	wrong=
	[ -r "$BR2_CONFIG" ] || fail "missing Buildroot configuration"
	if grep -qx BR2_PACKAGE_OPENDOT_STAGE1_STOCK_LOADER=y "$BR2_CONFIG"; then
		fail "OPENDOT_WRITABLE_DATA requires OpenDot U-Boot"
	fi
	;;
*) fail "OPENDOT_WRITABLE_DATA must be 0 or 1" ;;
esac
actual=$(sed -n "/^$symbol=/p; /^# $symbol /p" "$1")
[ "$actual" = "$expected" ] || fail "expected $expected in kernel .config"
[ -s "$2" ] || fail "missing kernel Image"

has() {
	if grep -azxF "$1" "$2" > /dev/null; then
		return 0
	else
		[ "$?" = 1 ] || fail "cannot read kernel Image"
		return 1
	fi
}

for policy in "cache boot_a system_a" "cache boot_b system_b"; do
	has "$policy$tail" "$2" || fail "the kernel Image lacks the write guard policy '$policy$tail'"
	! has "$policy$wrong" "$2" || fail "the kernel Image has the write guard policy '$policy$wrong'"
done
