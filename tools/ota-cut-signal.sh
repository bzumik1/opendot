#!/bin/sh
set -eu
sys=${CUT_SYS:-/sys/class/ubi}
dev=${CUT_DEV:-/dev}
pause=${CUT_PAUSE:-1}
limit=${CUT_LIMIT:-3600}
leb=258048

fail() {
	echo "ota-cut-signal: $*" >&2
	exit 1
}

cache=
for dir in "$sys"/ubi0_*; do
	[ -f "$dir/name" ] || continue
	[ "$(cat "$dir/name")" = cache ] || continue
	[ -z "$cache" ] || fail "more than one volume is called cache"
	[ "$(cat "$dir/usable_eb_size")" = "$leb" ] || fail "cache has another block size"
	cache=$dev/${dir##*/}
done
[ -n "$cache" ] || fail "no volume is called cache"

copy() {
	dd if="$cache" bs=4096 skip="$1" count=1 2> /dev/null | hexdump -v -n 16 -e '16/1 "%u " "\n"'
}

load() {
	first=$(copy 0)
	second=$(copy $((leb / 4096)))
	[ -n "$first" ] && [ "$first" = "$second" ] || return 1
	# shellcheck disable=SC2086
	set -- $first
	[ "$#" = 16 ] && [ "$1 $2 $3 $4" = "79 68 66 82" ] || return 1
	seq=$((${9} + ${10} * 256 + ${11} * 65536 + ${12} * 16777216))
	active=${13}
	flags=${14}
}

load || fail "the two copies of the record differ or cannot be read"
case $active in
	0) name=b mask=2 ;;
	1) name=a mask=1 ;;
	*) fail "the record names no slot" ;;
esac
[ $((flags & mask)) != 0 ] || fail "slot $name is already marked not bootable, so its first record write gives no signal; finish one installation first"
start=$seq
from=$active
told=0
echo "WAIT: record $start, slot $name is still bootable. Do not cut the power. Start the update now."

count=0
while [ "$count" -lt "$limit" ]; do
	count=$((count + 1))
	sleep "$pause"
	load || continue
	[ "$active" = "$from" ] || fail "the active slot changed; do not cut the power"
	[ "$seq" != "$start" ] || continue
	if [ "$seq" = $((start + 1)) ] && [ $((flags & mask)) = 0 ]; then
		[ "$told" = 1 ] || echo "CUT NOW: record $seq, slot $name is marked not bootable in both copies."
		told=1
	else
		echo "TOO LATE: record $seq. Do not cut the power. Let the update finish and repeat the test."
		exit 3
	fi
done
echo "NO MORE SIGNAL: nothing more was read for $limit rounds. Do not cut the power."
exit 4
