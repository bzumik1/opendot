#!/bin/sh
set -eu
export LC_ALL=C

fail() {
	echo "post-image: $1. Run tools/build-image.sh linux-dirclean and rebuild." >&2
	exit 1
}

symbol=CONFIG_GPIO_AMZNCPLD_MUTE_DIAG
diag=${OPENDOT_MUTE_DIAG-0}
case "$diag" in
0) expected="# $symbol is not set" ;;
1)
	expected="$symbol=y"
	[ -r "$BR2_CONFIG" ] || fail "missing Buildroot configuration"
	if grep -qx BR2_PACKAGE_OPENDOT_STAGE1_STOCK_LOADER=y "$BR2_CONFIG"; then
		fail "OPENDOT_MUTE_DIAG requires OpenDot U-Boot"
	fi
	;;
*) fail "OPENDOT_MUTE_DIAG must be 0 or 1" ;;
esac
actual=$(sed -n "/^$symbol=/p; /^# $symbol /p" "$1")
[ "$actual" = "$expected" ] || fail "expected $expected in kernel .config"
[ -s "$2" ] || fail "missing kernel Image"
for attr in mute_diag mute_irq_faults mute_gpio_fault mute_irq_meta; do
	if grep -azxF "$attr" "$2" >/dev/null; then
		found=1
	else
		[ "$?" = 1 ] || fail "cannot read kernel Image"
		found=0
	fi
	[ "$found" = "$diag" ] || fail "unexpected $attr state in kernel Image"
done
