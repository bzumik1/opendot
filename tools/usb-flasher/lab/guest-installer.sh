#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
set -u
export PATH=/usr/sbin:/sbin:/bin LC_ALL=C
mount -t proc proc /proc
mount -t sysfs sysfs /sys
mount -t devtmpfs devtmpfs /dev 2> /dev/null

say() {
	echo "LAB $*" > /dev/kmsg
}

finish() {
	say "$1"
	sleep 1
	busybox poweroff -f
	sleep 60
}

serial=/sys/module/g_serial/parameters
say "release $(cat /proc/sys/kernel/osrelease)"
say "cmdline $(cat /proc/cmdline)"
for name in idVendor idProduct iSerialNumber; do
	say "$name $(cat "$serial/$name" 2> /dev/null)"
done
if [ -e /sys/class/ubi/opendot_guard ]; then
	say "guard present: $(cat /sys/class/ubi/opendot_guard)"
else
	say "guard absent"
fi
[ -c /dev/ubi_ctrl ] || finish "FAILED: no /dev/ubi_ctrl"
say "ubi_ctrl present"
say "mtd $(busybox tail -n +2 /proc/mtd | busybox wc -l)"
say "udc $(busybox ls /sys/class/udc 2> /dev/null | busybox wc -l)"
say "gadget port $([ -c /dev/ttyGS0 ] && echo present || echo missing)"
finish "PASSED"
