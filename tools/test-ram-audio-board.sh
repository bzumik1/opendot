#!/bin/sh
set -eu

[ "$#" = 3 ] || { echo "usage: $0 IMAGE DTB HELPER" >&2; exit 2; }
tools=$(cd "$(dirname "$0")" && pwd)
image=$1
dtb=$2
helper=$3
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

build() {
	sh "$tools/make-ram-linux-fit.sh" --image "$image" --dtb "$1" --audio-read-only "$helper" --out "$work/audio.itb" > "$work/build.log"
}

check() {
	python3 -IB "$tools/check-ram-audio-fit.py" "$work/audio.itb" "$image" "$1" "$helper"
}

build "$dtb"
check "$dtb"
bad=$work/modified.dtb
for case_name in writable spoofed disabled bootstate reboot-mode-opendot playback cap mask; do
	cp "$dtb" "$bad"
	case "$case_name" in
	writable) fdtput -d "$bad" /soc/spi@11018000/flash@0/partitions/partition@340000 read-only ;;
	spoofed) fdtput -t s "$bad" /chosen opendot,slot a ;;
	disabled) fdtput -t s "$bad" /soc/watchdog@10007000 status disabled ;;
	bootstate|reboot-mode-opendot) fdtput -t s "$bad" "/soc/watchdog@10007000/$case_name" status okay ;;
	playback) fdtput "$bad" /sound opendot,playback-enabled ;;
	cap) fdtput -t u "$bad" /sound opendot,control-max 68 1 1 1 1 ;;
	mask) fdtput -t x "$bad" /sound opendot,amp-registers 21ff ff 41 20af 0 0 210f 1 0 ;;
	esac
	build "$bad"
	status=0
	check "$bad" > "$work/check.log" 2>&1 || status=$?
	if [ "$status" != 1 ] || ! grep -q '^RAM audio FIT refused' "$work/check.log"; then
		cat "$work/check.log" >&2
		echo "unexpected result for $case_name" >&2
		exit 1
	fi
	echo "refused $case_name"
done
