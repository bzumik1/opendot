#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
set -eu

here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)

usage() {
	echo "usage: $0 BUILDROOT_OUTPUT OUT_DIR" >&2
	exit 2
}

fail() {
	echo "usb-flasher: $*" >&2
	exit 1
}

[ $# -eq 2 ] || usage
build=$1
out=$2
image=$build/images/cannoli-612-Image
installed=$build/images/mt8519-amazon-cannoli-ro.dtb
target=$build/target/usr/sbin
for file in "$image" "$installed" "$target/ubiupdatevol" "$target/ubidetach" "$target/ubinfo" "$target/nanddump" \
	"$target/nandwrite" "$target/flash_erase"; do
	[ -f "$file" ] || fail "$file is missing"
done
if LC_ALL=C grep -aFq opendot_guard "$image"; then
	fail "$image has the slot write guard; the flasher needs a kernel without it"
fi

mkdir -p "$out"
dtb=$out/mt8519-amazon-cannoli-flasher.dtb
"$here/make-flasher-dtb.sh" "$installed" "$dtb"
"$here/build-reboot-arg.sh" "$out/reboot_arg"
"$repo/tools/make-ram-linux-fit.sh" --image "$image" --dtb "$dtb" --out "$out/opendot-usb-flasher.itb" --deadman 0 \
	--extra-bin "$target/ubiupdatevol:/usr/sbin/ubiupdatevol" \
	--extra-bin "$target/ubidetach:/usr/sbin/ubidetach" \
	--extra-bin "$target/ubinfo:/usr/sbin/ubinfo" \
	--extra-bin "$target/nanddump:/usr/sbin/nanddump" \
	--extra-bin "$target/nandwrite:/usr/sbin/nandwrite" \
	--extra-bin "$target/flash_erase:/usr/sbin/flash_erase" \
	--extra-bin "$here/sha256sum.sh:/usr/sbin/sha256sum" \
	--extra-bin "$out/reboot_arg:/usr/sbin/reboot_arg" \
	--extra-bin "$here/opendot-flash.sh:/usr/sbin/opendot-flash"
