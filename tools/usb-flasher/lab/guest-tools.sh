#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
set -u
export PATH=/usr/sbin:/sbin:/bin LC_ALL=C
mount -t proc proc /proc
mount -t sysfs sysfs /sys
mount -t devtmpfs devtmpfs /dev 2> /dev/null

say() {
	echo "KIT $*" > /dev/kmsg
}

finish() {
	say "$1"
	sleep 1
	busybox poweroff -f
	sleep 60
}

bad() {
	busybox head -n 5 /tmp/out | while IFS= read -r line; do
		say "output: $line"
	done
	say "FAILED: $*"
	finish "TOOLS FAILED"
}

expect() {
	want=$1
	text=$2
	shift 2
	"$@" > /tmp/out 2>&1 < /dev/null
	code=$?
	[ "$code" -eq "$want" ] || bad "$* returned $code instead of $want"
	busybox grep -qF -- "$text" /tmp/out || bad "$* did not print $text"
	say "OK $*: $code, $(busybox head -n 1 /tmp/out)"
}

say "START $(cat /kit/word)"
for tool in ubiattach ubidetach ubinfo ubiupdatevol nanddump nandwrite flash_erase sha256sum reboot_arg opendot-flash; do
	[ "$(command -v "$tool")" = "/usr/sbin/$tool" ] || bad "$tool is not the first in the path"
done
for tool in ubiattach ubidetach ubinfo ubiupdatevol nanddump nandwrite flash_erase; do
	expect 0 "2.2.1" "$tool" --version
done
printf abc > /tmp/abc
expect 0 ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad sha256sum /tmp/abc
[ ! -e /sys/class/ubi/opendot_guard ] || bad "the kernel has the write guard"
[ -c /dev/ubi_ctrl ] || bad "there is no /dev/ubi_ctrl"
busybox grep -q ubifs /proc/filesystems || bad "the kernel has no UBIFS"
expect 2 "usage: opendot-flash attach" opendot-flash
expect 1 "REFUSED: 0 MTD devices instead of 8" opendot-flash attach
expect 2 "bench checks only" opendot-flash bench
expect 2 "bench checks only" opendot-flash block
usage="usage: reboot_arg try-a|try-b|bootloader"
expect 2 "$usage" reboot_arg
expect 2 "$usage" reboot_arg normal
expect 2 "$usage" reboot_arg try-c
expect 2 "$usage" reboot_arg try-
expect 2 "$usage" reboot_arg try-bb
expect 2 "$usage" reboot_arg ""
expect 2 "$usage" reboot_arg try-a try-b
mkdir -p /etc
echo "lab:x:1000:1000::/:/bin/sh" >> /etc/passwd
expect 1 "reboot_arg: the kernel refused the restart" busybox start-stop-daemon -S -c 1000:1000 -x /usr/sbin/reboot_arg -- try-b
say "TOOLS PASSED"
say "RESTART $(cat /kit/word)"
sleep 1
reboot_arg "$(cat /kit/word)"
finish "TOOLS FAILED"
