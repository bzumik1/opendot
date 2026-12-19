#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
set -eu

SQFS=$1
POLICY=$2
BLOCK_BYTES=4096

fail() {
	echo "system-manifest: $*" >&2
	exit 1
}

case "$POLICY" in
uboot | stock-loader) ;;
*) fail "unknown slot policy $POLICY" ;;
esac
[ -f "$SQFS" ] || fail "$SQFS does not exist"
[ "$(head -c 4 "$SQFS")" = hsqs ] || fail "$SQFS is not SquashFS"
bytes=$(($(wc -c < "$SQFS")))
[ $((bytes % BLOCK_BYTES)) -eq 0 ] || fail "$SQFS is $bytes bytes, not a multiple of $BLOCK_BYTES"
used=$(od -An -v -tu1 -j40 -N8 "$SQFS" | awk '{ for (i = NF; i > 0; i--) n = n * 256 + $i } END { printf "%.0f", n }')
[ "$used" -le "$bytes" ] && [ $((bytes - used)) -lt "$BLOCK_BYTES" ] ||
	fail "$SQFS is $bytes bytes, but its superblock says $used"
digest=$(sha256sum < "$SQFS")
printf 'format 1\nslot-policy %s\nbytes %s\nsha256 %s\n' "$POLICY" "$bytes" "${digest%% *}"
