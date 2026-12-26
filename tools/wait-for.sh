#!/bin/sh
set -eu

usage() {
	echo "usage: [WAIT_INTERVAL=seconds] $0 SECONDS COMMAND [ARG ...]" >&2
	exit 2
}

[ $# -ge 2 ] || usage
case $1 in
'' | *[!0-9]*) usage ;;
esac
limit=$1
shift

start=$(date +%s)
until "$@"; do
	if [ $(($(date +%s) - start)) -ge "$limit" ]; then
		echo "wait-for: not done after $limit s: $*" >&2
		exit 124
	fi
	sleep "${WAIT_INTERVAL:-1}"
done
