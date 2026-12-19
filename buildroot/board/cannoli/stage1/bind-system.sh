#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
set -eu

SQFS=$1
POLICY=$2
STAGE_ROOT=$3
LIST=$4
OUT=$5
STAGED=$STAGE_ROOT/etc/opendot/system.manifest

fail() {
	echo "bind-system: $*" >&2
	exit 1
}

[ -f "$STAGED" ] || fail "stage 1 has no system manifest to fill in"
grep -qxF "file /etc/opendot/system.manifest $STAGED 0644 0 0" "$LIST" || fail "$LIST does not carry the system manifest"
sh "$(dirname "$0")/system-manifest.sh" "$SQFS" "$POLICY" > "$OUT.tmp"
mv "$OUT.tmp" "$OUT"
if ! cmp -s "$OUT" "$STAGED"; then
	cat "$OUT" > "$STAGED"
	touch -d "@${SOURCE_DATE_EPOCH:?BR2_REPRODUCIBLE must export SOURCE_DATE_EPOCH}" "$STAGED"
	touch "$LIST"
fi
