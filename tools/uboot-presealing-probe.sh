#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
set -eu
umask 077
export LC_ALL=C

[ "$#" -eq 1 ] || {
	echo "usage: uboot-presealing-probe.sh NEW_FILE" >&2
	exit 2
}
out=$1
[ ! -e "$out" ] || {
	echo "$out exists" >&2
	exit 1
}

CHOSEN=/proc/device-tree/chosen
MTD=/sys/class/mtd
UBI=/sys/class/ubi
RECORD=$((0x360))

value() {
	if [ -r "$1" ]; then
		busybox tr -d '\0' < "$1" | busybox tr '\n' ' ' | busybox sed 's/ *$//'
	else
		printf missing
	fi
}

digest() {
	set -- "$(busybox dd if="$1" bs=4096 2> /dev/null | busybox sha256sum)"
	echo "${1%% *}"
}

bytes() {
	busybox dd if="$1" bs=4096 skip="$2" count=1 2> /dev/null | busybox dd bs=1 skip="$3" count="$4" 2> /dev/null |
		busybox hexdump -v -e '1/1 "%02x"'
}

stamps() {
	busybox strings -t d -n 16 "$1" | busybox sed -n 's/^ *\([0-9]*\) OpenDot U-Boot 1$/\1/p'
}

{
	echo "probe 1"
	busybox sed 's/^\(........\).*/boot \1/' /proc/sys/kernel/random/boot_id
	busybox sed 's/^\([0-9]*\).*/uptime \1/' /proc/uptime
	build=$(digest /proc/version)
	echo "kernel $(value /proc/sys/kernel/osrelease) ${build%"${build#????????}"}"
	for name in uboot-build slot trial boot-reason fail-count; do
		case $name in
		trial | fail-count) text=$([ ! -r "$CHOSEN/opendot,$name" ] || busybox hexdump -v -e '1/1 "%02x"' "$CHOSEN/opendot,$name") ;;
		*) text=$(value "$CHOSEN/opendot,$name") ;;
		esac
		echo "chosen.$name ${text:-missing}"
	done
	echo "guard $(value "$UBI/opendot_uboot")"
	for n in 0 1 2 3 4 5 6 7; do
		echo "mtd.$n $(value "$MTD/mtd$n/name") $(value "$MTD/mtd$n/offset") $(value "$MTD/mtd$n/size") $(value "$MTD/mtd$n/flags")"
	done
	for n in 0 2 4 6; do
		echo "bl2.$((n / 2)) $(digest "/dev/mtd$n")"
	done
	for n in 1 3 5; do
		echo "reserve.$((n / 2)) $(bytes "/dev/mtd$n" 0 "$RECORD" 8)"
	done
	unit=$(digest /dev/ubi0_4)
	echo "unit ${unit%"${unit#????????}"}"
	echo "ubi.ro $(value "$UBI/ubi0/ro_mode")"
	n=0
	while [ "$n" -lt 17 ]; do
		dir=$UBI/ubi0/ubi0_$n
		echo "volume.$n $(value "$dir/name") $(value "$dir/type") $(value "$dir/reserved_ebs")"
		n=$((n + 1))
	done
	echo "misc $(bytes /dev/ubi0_6 0 "$RECORD" 8)"
	for pair in 0:uboot_a 1:uboot_b 2:tee1 3:tee2 13:mcupm_a 14:mcupm_b 15:scp_a 16:scp_b; do
		echo "sha.${pair#*:} $(digest "/dev/ubi0_${pair%%:*}")"
	done
	for pair in 0:a 1:b; do
		for at in $(stamps "/dev/ubi0_${pair%%:*}"); do
			echo "stamp.${pair#*:} $(busybox tail -c +"$((at + 1))" "/dev/ubi0_${pair%%:*}" | busybox head -c 64 | busybox hexdump -v -e '1/1 "%02x"')"
		done
	done
	n=0
	while [ "$n" -lt 2027 ]; do
		head=$(busybox dd if=/dev/mtd7 bs=2048 skip="$((n * 128 + 1))" count=1 2> /dev/null | busybox hexdump -v -n 64 -e '1/1 "%02x"')
		case $head in
		55424921????????0000000[016]*) echo "vid.$n $head" ;;
		esac
		n=$((n + 1))
	done
	busybox sed 's/^\([0-9]*\).*/until \1/' /proc/uptime
	echo "end"
} > "$out"
busybox tail -n 1 "$out"
