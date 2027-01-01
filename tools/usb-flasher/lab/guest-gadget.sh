#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
set -u
export PATH=/bin LC_ALL=C
busybox mount -t proc proc /proc
busybox mount -t sysfs sysfs /sys
busybox mount -t devtmpfs devtmpfs /dev
busybox mount -t tmpfs tmpfs /run
exec > /dev/ttyAMA0 2>&1 < /dev/null

finish() {
	echo "LAB $1"
	busybox sleep 1
	busybox poweroff -f
	busybox sleep 60
}

answer() {
	# shellcheck disable=SC3045
	while IFS= read -r -t 20 line <&3; do
		line=$(printf %s "$line" | busybox tr -d '\r')
		case $line in
		*"OD1 $1 "*)
			reply=${line#*"OD1 $1 "}
			echo "LAB reply $reply"
			return
			;;
		esac
	done
	finish "FAILED: no answer to $1"
}

request() {
	mark=$1
	shift
	sum=$(printf %s "$*" | busybox sha256sum | busybox cut -c1-8)
	printf 'sh /run/od1/od1.sh %s %s %s\n' "$mark" "$sum" "$*" >&3
	answer "$mark"
}

want() {
	[ "$reply" = "$1" ] || finish "FAILED: '$reply' instead of '$1'"
}

echo "LAB cmdline $(busybox cat /proc/cmdline)"
tries=0
while [ ! -c /dev/ttyACM0 ] || [ ! -c /dev/ttyGS0 ]; do
	[ "$tries" -lt 100 ] || finish "FAILED: no serial port"
	busybox usleep 100000
	tries=$((tries + 1))
done
device=$(busybox readlink -f /sys/class/tty/ttyACM0/device/..)
for name in idVendor idProduct serial manufacturer product; do
	echo "LAB $name $(busybox cat "$device/$name" 2> /dev/null)"
done
echo "LAB descriptor $(busybox head -c 18 "$device/descriptors" | busybox hexdump -ve '1/1 "%02x"')"

busybox mkdir -p /run/od1
busybox cp /od1.sh /run/od1/od1.sh
exec 3<> /dev/ttyACM0
busybox stty -F /dev/ttyACM0 raw -echo
busybox setsid busybox sh -c 'exec busybox sh -i < /dev/ttyGS0 > /dev/ttyGS0 2>&1' &
printf "busybox stty -echo; echo OD1 ''n0 READY\n" >&3
answer n0

busybox head -c 3000 /dev/urandom > /run/sent
digest=$(busybox sha256sum < /run/sent | busybox cut -c1-64)
request n1 put probe 0 3000 "$digest"
want READY
busybox base64 /run/sent | while IFS= read -r line; do
	printf ':%s\n' "$line"
done >&3
printf '.\n' >&3
answer n1
want "OK 3000"
request n2 stat probe
want "OK 3000 $digest"
request n3 get probe 0 3000
want "DATA 3000 $digest"
: > /run/text
# shellcheck disable=SC3045
while IFS= read -r -t 20 line <&3; do
	line=$(printf %s "$line" | busybox tr -d '\r')
	[ "$line" != "OD1 n3 OK" ] || break
	printf '%s\n' "$line" >> /run/text
done
busybox base64 -d /run/text > /run/received
busybox cmp /run/sent /run/received || finish "FAILED: other bytes came back"
request n4 stat missing
want "ERR E_NOFILE missing"
finish PASSED
