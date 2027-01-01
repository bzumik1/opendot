#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
set -eu

fail() {
	echo "check-slot-guard: $*" >&2
	exit 1
}

[ $# -eq 2 ] || fail "usage: check-slot-guard.sh with|without IMAGE"
[ -s "$2" ] || fail "$2 is missing"
case $1 in
with)
	LC_ALL=C tr '\0' '\n' < "$2" | LC_ALL=C grep -axqF opendot_guard ||
		fail "$2 has no slot write guard, it is not a kernel for a slot"
	;;
without)
	found=0
	LC_ALL=C grep -aqF opendot_guard "$2" || found=$?
	[ "$found" = 1 ] || fail "$2 has the slot write guard, it is not the installer kernel"
	;;
*) fail "usage: check-slot-guard.sh with|without IMAGE" ;;
esac
