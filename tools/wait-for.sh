#!/bin/sh
set -eu

usage() {
	echo "usage: [WAIT_INTERVAL=positive_whole_seconds] $0 SECONDS COMMAND [ARG ...]" >&2
	exit 2
}

[ $# -ge 2 ] || usage
limit=$1
interval=${WAIT_INTERVAL:-1}
shift
for value in "$limit" "$interval"; do
	case $value in
	'' | *[!0-9]*) usage ;;
	esac
	[ "$value" -le 2147483647 ] 2>/dev/null || usage
done
[ "$interval" -gt 0 ] || usage
limit=${limit#"${limit%%[!0]*}"}
limit=${limit:-0}

start=$(date +%s)
until "$@"; do
	remaining=$((limit - ($(date +%s) - start)))
	if [ "$remaining" -le 0 ]; then
		echo "wait-for: not done after $limit s" >&2
		exit 124
	fi
	[ "$interval" -le "$remaining" ] || interval=$remaining
	sleep "$interval"
done
