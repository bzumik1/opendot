#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
set -eu

fail() {
	echo "installer-kernel: $*" >&2
	exit 1
}

board=$(cd "$(dirname "$0")" && pwd)
ids=$board/../../../tools/usb-ids.py
guard=CONFIG_MTD_UBI_OPENDOT_GUARD

forced() {
	[ "$(grep -c '^CONFIG_CMDLINE=' "$1")" = 1 ] || fail "$1 has not exactly one CONFIG_CMDLINE"
	sed -n 's/^CONFIG_CMDLINE="\(.*\)"$/\1/p' "$1"
}

expected() {
	entries=$(python3 -IB "$ids" cmdline)
	cmdline=$(forced "$1")
	[ -n "$cmdline" ] || fail "$1 has an empty CONFIG_CMDLINE"
	[ "$(grep -cx -e "$guard=y" "$1")" = 1 ] || fail "$1 has not exactly one $guard=y"
	awk -v line="CONFIG_CMDLINE=\"$cmdline $entries\"" -v guard="$guard" '
		/^CONFIG_CMDLINE=/ { print line; next }
		$0 == guard "=y" { print "# " guard " is not set"; next }
		$0 ~ "^(# )?" guard "_(USERDATA|UBOOT)[ =]" { next }
		{ print }
	' "$1"
}

case "${1-}" in
prepare)
	[ $# -eq 3 ] || fail "usage: installer-kernel.sh prepare LINUX COPY"
	[ ! -e "$3" ] || fail "$3 exists"
	cp -a --reflink=auto "$2" "$3"
	expected "$2/.config" > "$3/.config.new"
	mv "$3/.config.new" "$3/.config"
	;;
finish)
	[ $# -eq 4 ] || fail "usage: installer-kernel.sh finish LINUX COPY IMAGE"
	expected "$2/.config" | cmp -s - "$3/.config" ||
		fail "the configuration differs from the installed kernel in more than the command line and the slot write guard"
	cmp -s "$2/usr/initramfs_inc_data" "$3/usr/initramfs_inc_data" ||
		fail "the built-in initramfs differs from the installed kernel"
	sh "$board/check-slot-guard.sh" without "$3/arch/arm64/boot/Image"
	cp "$3/arch/arm64/boot/Image" "$4"
	rm -rf "$3"
	;;
*)
	fail "usage: installer-kernel.sh prepare|finish ..."
	;;
esac
