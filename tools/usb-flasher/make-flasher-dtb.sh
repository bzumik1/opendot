#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
set -eu

fail() {
	echo "make-flasher-dtb: $*" >&2
	exit 1
}

[ $# -eq 2 ] || {
	echo "usage: $0 IN.dtb OUT.dtb" >&2
	exit 2
}
in=$1
out=$2
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

dtc -q -I dtb -O dts "$in" > "$tmp/in.dts"
paths=$(awk '
	/\{$/ { name = $0; gsub(/^[ \t]+|[ \t]*\{$/, "", name); depth++; path[depth] = name; next }
	/^[ \t]*\};$/ { depth--; next }
	/^[ \t]*label = "ubi0";$/ { p = ""; for (i = 2; i <= depth; i++) p = p "/" path[i]; print p }
' "$tmp/in.dts")
[ -n "$paths" ] && [ "$(echo "$paths" | wc -l)" -eq 1 ] || fail "$in does not have exactly one partition ubi0"
case $paths in */partitions/partition@340000) ;; *) fail "ubi0 is at $paths" ;; esac
parent=${paths%/*}

cp "$in" "$tmp/out.dtb"
if fdtget -p "$in" "$paths" | grep -qx read-only; then
	fdtput -d "$tmp/out.dtb" "$paths" read-only
fi

seen=0
for node in $(fdtget -l "$tmp/out.dtb" "$parent"); do
	seen=$((seen + 1))
	if [ "$node" = partition@340000 ]; then
		! fdtget -p "$tmp/out.dtb" "$parent/$node" | grep -qx read-only || fail "ubi0 is still read-only"
	else
		fdtget -p "$tmp/out.dtb" "$parent/$node" | grep -qx read-only || fail "$node is writable"
	fi
done
[ "$seen" -eq 8 ] || fail "$seen partitions instead of 8"

dtc -q -I dtb -O dts "$tmp/out.dtb" > "$tmp/out.dts"
change=$(diff "$tmp/in.dts" "$tmp/out.dts" | grep '^[<>]' || :)
[ -z "$(echo "$change" | grep -v '^<[[:space:]]*read-only;$' || :)" ] && [ "$(echo "$change" | grep -c .)" -le 1 ] ||
	fail "more than the read-only property of ubi0 changed"
mv "$tmp/out.dtb" "$out"
