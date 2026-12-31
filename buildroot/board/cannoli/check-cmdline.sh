#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
set -eu

fail() {
	echo "check-cmdline: $*" >&2
	exit 1
}

[ $# -eq 2 ] || [ $# -eq 3 ] || fail "usage: check-cmdline.sh CMDLINE IMAGE [INSTALLER_IMAGE]"
cmdline=$1
ids=$(cd "$(dirname "$0")" && pwd)/../../../tools/usb-ids.py

carries() {
	LC_ALL=C tr '\0' '\n' < "$1" | LC_ALL=C grep -axqF -e "$2"
}

numbers() {
	LC_ALL=C grep -aqE 'g_serial[.](idVendor|idProduct|iSerialNumber|bcdDevice|iManufacturer|iProduct)=' "$1"
}

case " $cmdline " in
*" g_serial."*) fail "the installed kernel names the USB gadget in its command line" ;;
esac
carries "$2" "$cmdline" || fail "$2 does not carry the forced command line"
! numbers "$2" || fail "$2 sets the USB gadget in its command line"

[ $# -eq 3 ] || exit 0
[ -f "$3" ] || fail "$3 is missing"
entries=$(python3 -IB "$ids" cmdline)
carries "$3" "$cmdline $entries" ||
	fail "$3 does not carry the command line of the installed kernel with '$entries'"
! carries "$3" "$cmdline" || fail "$3 also carries the command line of the installed kernel"
echo "check-cmdline: $3 differs in the command line by '$entries'"
