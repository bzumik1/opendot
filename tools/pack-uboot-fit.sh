#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
set -eu

TEXT_BASE=44e00000
ANTI_ROLLBACK_VERSION=2
VOLUME_SIZE=1032192

repo=$(cd "$(dirname "$0")/.." && pwd)

usage() {
	echo "usage: $0 --uboot u-boot.bin --out u-boot-fit.img [--mkimage mkimage] [--its opendot-uboot.its]" >&2
	exit 2
}

fail() {
	echo "pack-uboot-fit: $*" >&2
	exit 1
}

uboot=
out=
mkimage=mkimage
its=$repo/bootloader/u-boot/its/opendot-uboot.its
while [ $# -gt 0 ]; do
	[ $# -ge 2 ] || usage
	case $1 in
	--uboot) uboot=$2 ;;
	--out) out=$2 ;;
	--mkimage) mkimage=$2 ;;
	--its) its=$2 ;;
	*) usage ;;
	esac
	shift 2
done
[ -n "$uboot" ] && [ -n "$out" ] || usage
[ -s "$uboot" ] || fail "no such u-boot.bin: $uboot"
[ -s "$its" ] || fail "no such FIT template: $its"
command -v "$mkimage" >/dev/null || fail "mkimage is not installed: $mkimage"
command -v dtc >/dev/null || fail "dtc is not installed; mkimage -f needs it"
command -v fdtget >/dev/null || fail "fdtget is not installed"
[ "$(od -An -c -j56 -N4 "$uboot" | tr -d ' ')" = ARMd ] || fail "$uboot has no arm64 Image header"

SOURCE_DATE_EPOCH=${SOURCE_DATE_EPOCH:-0}
export SOURCE_DATE_EPOCH

sha256() {
	if command -v sha256sum >/dev/null; then
		sha256sum "$1" | awk '{ print $1 }'
	else
		shasum -a 256 "$1" | awk '{ print $1 }'
	fi
}

size_of() {
	wc -c <"$1" | tr -d ' '
}

expect() {
	[ "$2" = "$3" ] || fail "$1 is '$2', not '$3'"
}

prop() {
	fdtget -t "$1" "$fit" "$2" "$3" 2>/dev/null || fail "the FIT has no readable $2 $3"
}

expect_prop() {
	value=$(prop "$1" "$2" "$3") || exit 1
	expect "$2 $3" "$value" "$4"
}

expect_node() {
	props=$(fdtget -p "$fit" "$1" 2>/dev/null) || fail "the FIT has no $1"
	expect "$1 properties" "$(echo $props)" "$2"
	nodes=$(fdtget -l "$fit" "$1") || fail "cannot list $1"
	expect "$1 subnodes" "$(echo $nodes)" "$3"
}

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
trap 'exit 1' INT TERM

cp "$its" "$tmp/u-boot.its"
cp "$uboot" "$tmp/u-boot.bin"
"$mkimage" -f "$tmp/u-boot.its" "$tmp/u-boot.itb" >"$tmp/mkimage.log" 2>&1 ||
	fail "mkimage failed: $(cat "$tmp/mkimage.log")"

bytes=$(size_of "$tmp/u-boot.itb")
[ "$bytes" -le "$VOLUME_SIZE" ] || fail "the FIT is $bytes B, more than the $VOLUME_SIZE B volume"
fit=$tmp/u-boot-fit.img
{
	cat "$tmp/u-boot.itb"
	head -c $((VOLUME_SIZE - bytes)) /dev/zero
} >"$fit"
expect "image size" "$(size_of "$fit")" "$VOLUME_SIZE"
expect "FIT magic" "$(od -An -tx1 -N4 "$fit" | tr -d ' ')" d00dfeed
totalsize=$(od -An -tu1 -j4 -N4 "$fit")
set -- $totalsize
expect "FIT totalsize" "$(($1 << 24 | $2 << 16 | $3 << 8 | $4))" "$bytes"

expect_node / "timestamp description #address-cells" "images configurations"
expect_node /images "" kernel-1
expect_node /images/kernel-1 "description data type arch os compression load entry" hash-1
expect_node /images/kernel-1/hash-1 "value algo" ""
expect_node /configurations default conf-1
expect_node /configurations/conf-1 "description kernel anti-rollback-version" ""

expect_prop u / timestamp "$SOURCE_DATE_EPOCH"
expect_prop u / '#address-cells' 1
expect_prop s /images/kernel-1 type kernel
expect_prop s /images/kernel-1 arch arm64
expect_prop s /images/kernel-1 os linux
expect_prop s /images/kernel-1 compression none
expect_prop x /images/kernel-1 load "$TEXT_BASE"
expect_prop x /images/kernel-1 entry "$TEXT_BASE"
expect_prop s /images/kernel-1/hash-1 algo sha256
expect_prop s /configurations default conf-1
expect_prop s /configurations/conf-1 kernel kernel-1
expect_prop u /configurations/conf-1 anti-rollback-version "$ANTI_ROLLBACK_VERSION"
expect_prop bx /configurations/conf-1 anti-rollback-version "0 0 0 $ANTI_ROLLBACK_VERSION"

fdtget -t r "$fit" /images/kernel-1 data >"$tmp/data" || fail "cannot read the FIT payload"
head -c "$(size_of "$uboot")" "$tmp/data" | cmp -s - "$uboot" || fail "the FIT payload is not $uboot"
digest=$(prop bx /images/kernel-1/hash-1 value) || exit 1
digest=$(for b in $digest; do printf '%02x' "0x$b"; done)
expect "/images/kernel-1/hash-1 value" "$digest" "$(sha256 "$uboot")"

mv "$fit" "$out"

echo "u-boot $(sha256 "$uboot") $uboot"
echo "fit $(sha256 "$out") $out $bytes B, zero-padded to $VOLUME_SIZE B, anti-rollback-version $ANTI_ROLLBACK_VERSION"
