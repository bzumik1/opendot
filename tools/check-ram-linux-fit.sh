#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
set -eu

usage() {
	echo "usage: $0 --fit ram-linux.itb --image Image --dtb mt8519-amazon-cannoli-ro.dtb --deadman SECONDS" >&2
	exit 2
}

fail() {
	echo "check-ram-linux-fit: $*" >&2
	exit 1
}

fit=
image=
dtb=
deadman=
while [ $# -gt 0 ]; do
	[ $# -ge 2 ] || usage
	case $1 in
	--fit) fit=$2 ;;
	--image) image=$2 ;;
	--dtb) dtb=$2 ;;
	--deadman) deadman=$2 ;;
	*) usage ;;
	esac
	shift 2
done
[ -n "$fit" ] && [ -n "$image" ] && [ -n "$dtb" ] && [ -n "$deadman" ] || usage
for f in "$fit" "$image" "$dtb"; do
	[ -s "$f" ] || fail "no such file: $f"
done
for t in cpio dtc dumpimage fdtget gzip sha256sum; do
	command -v "$t" >/dev/null || fail "$t is not installed"
done

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
trap 'exit 1' INT TERM

expect() {
	got=$(fdtget -t "$1" "$fit" "$2" "$3" 2>/dev/null) || fail "$2 has no $3"
	[ "$got" = "$4" ] || fail "$2 $3 is '$got', not '$4'"
}

expect_nodes() {
	got=$(fdtget -l "$fit" "$1" | sort | tr '\n' ' ')
	[ "$got" = "$2 " ] || fail "$1 holds '$got', not '$2'"
}

extract() {
	dumpimage -T flat_dt -p "$1" -o "$tmp/$2" "$fit" >/dev/null || fail "cannot extract $2"
	expect s "/images/$2/hash-1" algo sha256
	cells=$(fdtget -t x "$fit" "/images/$2/hash-1" value) || fail "$2 has no hash value"
	want=
	for cell in $cells; do
		want=$want$(printf '%08x' "0x$cell")
	done
	got=$(sha256sum <"$tmp/$2" | cut -d' ' -f1)
	[ "$got" = "$want" ] || fail "$2 has SHA-256 $got, its hash-1 says $want"
}

expect_nodes /images 'fdt-1 kernel-1 ramdisk-1'
expect_nodes /configurations conf-1
expect s /configurations default conf-1
expect s /configurations/conf-1 kernel kernel-1
expect s /configurations/conf-1 fdt fdt-1
expect s /configurations/conf-1 ramdisk ramdisk-1

expect s /images/kernel-1 type kernel
expect s /images/kernel-1 compression gzip
expect x /images/kernel-1 load 40200000
expect x /images/kernel-1 entry 40200000
expect s /images/fdt-1 type flat_dt
expect s /images/fdt-1 compression none
expect x /images/fdt-1 load 46000000
expect s /images/ramdisk-1 type ramdisk
expect s /images/ramdisk-1 compression none
expect x /images/ramdisk-1 load 52000000
for i in kernel-1 fdt-1 ramdisk-1; do
	expect s "/images/$i" arch arm64
done

extract 0 kernel-1
extract 1 fdt-1
extract 2 ramdisk-1

gzip -dc <"$tmp/kernel-1" >"$tmp/Image" || fail "kernel-1 is not gzip"
cmp -s "$tmp/Image" "$image" || fail "kernel-1 is not $image"
cmp -s "$tmp/fdt-1" "$dtb" || fail "fdt-1 is not $dtb"

[ "$(fdtget -t s "$tmp/fdt-1" / compatible)" = 'amazon,cannoli mediatek,mt8519' ] || fail "fdt-1 is not amazon,cannoli"
dtc -q -I dtb -O dts -o "$tmp/fdt-1.dts" "$tmp/fdt-1" || fail "dtc cannot read fdt-1"
partitions=$(awk '
	/partition@.*\{$/ { in_part = 1; ro = "writable"; label = "?" }
	in_part && /label = / { label = $3; gsub(/[";]/, "", label) }
	in_part && /read-only;/ { ro = "read-only" }
	in_part && /\};/ { print label, ro; in_part = 0 }
' "$tmp/fdt-1.dts")
echo "$partitions" | grep -qx 'ubi0 read-only' || fail "fdt-1 has no read-only ubi0 partition"
writable=$(echo "$partitions" | sed -n 's/ writable$//p' | tr '\n' ' ')
[ -z "$writable" ] || fail "fdt-1 has writable MTD partitions: $writable"

gzip -dc <"$tmp/ramdisk-1" >"$tmp/overlay.cpio" || fail "ramdisk-1 is not gzip"
[ "$(cpio -it --quiet <"$tmp/overlay.cpio")" = init ] || fail "ramdisk-1 holds more than /init"
mkdir "$tmp/overlay"
(cd "$tmp/overlay" && cpio -id --quiet <"$tmp/overlay.cpio") || fail "cannot unpack ramdisk-1"
init=$tmp/overlay/init
[ -x "$init" ] || fail "/init is not executable"
sh -n "$init" || fail "/init does not parse"
for s in ubiattach ubiupdatevol flash_erase nandwrite /dev/mtd /dev/ubi /dev/watchdog; do
	! grep -qF "$s" "$init" || fail "/init mentions $s"
done
if [ "$deadman" = 0 ]; then
	for s in keepalive sysrq-trigger; do
		! grep -qF "$s" "$init" || fail "/init mentions $s without a deadman"
	done
else
	for s in "	sleep $deadman" '	[ -e /keepalive ] && exit 0' '	echo b > /proc/sysrq-trigger' \
		"log \"deadman $deadman s, run ': > /keepalive' to stay\""; do
		grep -qxF "$s" "$init" || fail "/init lacks the line '$s'"
	done
fi

echo "$fit: conf-1, kernel-1 at 0x40200000, fdt-1 at 0x46000000, ramdisk-1 at 0x52000000, SHA-256 verified, $(echo "$partitions" | grep -c .) MTD partitions all read-only, deadman $deadman s"
