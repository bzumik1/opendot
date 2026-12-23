#!/bin/sh
set -eu

fail() {
	echo "check-slot-writer: $*" >&2
	exit 1
}

[ $# -eq 1 ] || fail "usage: check-slot-writer.sh INSTALLER"
installer=$1
if [ -L "$installer" ] || [ ! -f "$installer" ] || [ ! -s "$installer" ]; then
	fail "$installer is missing, empty or a symlink"
fi
if [ -n "${OPENDOT_QEMU_AARCH64+x}" ]; then
	runner=$OPENDOT_QEMU_AARCH64
elif [ "$(uname -m)" = aarch64 ]; then
	runner=
else
	runner=qemu-aarch64-static
fi
if [ -n "$runner" ]; then
	command -v "$runner" > /dev/null || fail "$runner is missing; without it the slot writer of the installer cannot be checked"
	writer=$("$runner" "$installer" --writer) || fail "$installer --writer failed"
else
	writer=$("$installer" --writer) || fail "$installer --writer failed"
fi
[ "$writer" = leb-change ] || fail "$installer writes slots with '$writer'; an image may only carry leb-change"
