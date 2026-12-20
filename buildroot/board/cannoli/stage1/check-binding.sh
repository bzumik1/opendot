#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
set -eu

IMAGE=$1
SYSTEM_MAP=$2
INITRAMFS=$3
SQFS=$4
POLICY=$5
HERE=$(cd "$(dirname "$0")" && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

fail() {
	echo "check-binding: $*" >&2
	exit 1
}

address() {
	a=$(awk -v name="$1" '$3 == name { print $1; exit }' "$SYSTEM_MAP")
	[ "${#a}" -eq 16 ] || fail "$SYSTEM_MAP has no $1"
	echo "0x${a#????????}"
}

text=$(address _text)
start=$(address __initramfs_start)
offset=$(((start - text) & 0xffffffff))
bytes=$(($(wc -c < "$INITRAMFS")))
tail -c "+$((offset + 1))" "$IMAGE" | head -c "$bytes" > "$tmp/initramfs"
cmp -s "$tmp/initramfs" "$INITRAMFS" || fail "$IMAGE does not contain $INITRAMFS"
zstd -q -d -c < "$tmp/initramfs" > "$tmp/cpio" || fail "the initramfs in $IMAGE does not unpack"
if [ "$#" -eq 6 ]; then
	sh "$HERE/check-inputs.sh" "$6" "$tmp/cpio"
fi
[ "$(cpio -it --quiet < "$tmp/cpio" | grep -cx etc/opendot/system.manifest)" = 1 ] ||
	fail "the initramfs in $IMAGE does not have exactly one system manifest"
cpio -i --quiet --to-stdout etc/opendot/system.manifest < "$tmp/cpio" > "$tmp/embedded"
sh "$HERE/system-manifest.sh" "$SQFS" "$POLICY" > "$tmp/expected"
cmp -s "$tmp/embedded" "$tmp/expected" || fail "the system manifest in $IMAGE does not describe $SQFS with slot policy $POLICY"
