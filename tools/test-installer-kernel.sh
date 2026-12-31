#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
set -eu

repo=$(cd "$(dirname "$0")/.." && pwd)
board=$repo/buildroot/board/cannoli
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
trap 'exit 1' HUP INT TERM
count=0

fail() {
	echo "test-installer-kernel: $*" >&2
	exit 1
}

refused() {
	name=$1
	text=$2
	shift 2
	count=$((count + 1))
	if "$@" > "$work/log" 2>&1; then
		fail "$name was accepted"
	fi
	grep -qF -e "$text" "$work/log" || {
		cat "$work/log" >&2
		fail "$name: no '$text'"
	}
}

accepted() {
	name=$1
	shift
	count=$((count + 1))
	"$@" > "$work/log" 2>&1 || {
		cat "$work/log" >&2
		fail "$name was refused"
	}
}

cmdline=$(sed -n 's/^CONFIG_CMDLINE="\(.*\)"$/\1/p' "$board/echo64/configs/mt8519-612-base.config")
entries=$(python3 -IB "$repo/tools/usb-ids.py" cmdline)
image() {
	printf 'code\0%s\0idVendor\0g_serial.idVendor\0more' "$1"
}
image "$cmdline" > "$work/installed"
image "$cmdline $entries" > "$work/installer"

check() {
	sh "$board/check-cmdline.sh" "$@"
}
accepted "the installed kernel alone" check "$cmdline" "$work/installed"
accepted "both kernels" check "$cmdline" "$work/installed" "$work/installer"
refused "a configuration with the USB numbers" "names the USB gadget" check "$cmdline $entries" "$work/installer"
refused "an installed kernel with the USB numbers" "does not carry the forced" check "$cmdline" "$work/installer"
{ cat "$work/installed"; printf '\0%s\0' "${entries%% *}"; } > "$work/both"
refused "an installed kernel with a second line" "sets the USB gadget" check "$cmdline" "$work/both"
refused "the installed kernel as the installer's" "does not carry the command line" check "$cmdline" "$work/installed" "$work/installed"
refused "no installer kernel" "is missing" check "$cmdline" "$work/installed" "$work/none"
{ cat "$work/installer"; printf '\0%s\0' "$cmdline"; } > "$work/both"
refused "an installer kernel with both lines" "also carries" check "$cmdline" "$work/installed" "$work/both"
for wrong in "$cmdline  $entries" "$cmdline $entries quiet" "$cmdline ${entries% *}" "$entries $cmdline" \
	"$cmdline $(printf '%s' "$entries" | tr 2 3)"; do
	image "$wrong" > "$work/wrong"
	refused "an installer kernel with '$wrong'" "does not carry the command line" \
		check "$cmdline" "$work/installed" "$work/wrong"
done

linux=$work/linux
copy=$work/copy
mkdir -p "$linux/usr" "$linux/arch/arm64/boot"
printf 'CONFIG_A=y\nCONFIG_CMDLINE="%s"\nCONFIG_CMDLINE_FORCE=y\n' "$cmdline" > "$linux/.config"
printf initramfs > "$linux/usr/initramfs_inc_data"
printf old > "$linux/arch/arm64/boot/Image"
(cd "$linux" && find . -type f -exec sha256sum {} + | sort) > "$work/before"
kernel() {
	sh "$board/installer-kernel.sh" "$@"
}
again() {
	rm -rf "$copy"
	kernel prepare "$linux" "$copy"
	printf new > "$copy/arch/arm64/boot/Image"
}
accepted "the copy" again
[ "$(diff "$linux/.config" "$copy/.config" | grep -c '^>')" = 1 ] || fail "the copy differs in more than one line"
grep -qxF "CONFIG_CMDLINE=\"$cmdline $entries\"" "$copy/.config" || fail "the copy has another command line"
refused "a copy over a copy" "exists" kernel prepare "$linux" "$copy"
accepted "the finished kernel" kernel finish "$linux" "$copy" "$work/Image"
[ "$(cat "$work/Image")" = new ] || fail "another Image was installed"
[ ! -e "$copy" ] || fail "the copy was left behind"
again
echo CONFIG_B=y >> "$copy/.config"
refused "another option" "more than the command line" kernel finish "$linux" "$copy" "$work/Image"
again
cp "$linux/.config" "$copy/.config"
refused "the old command line" "more than the command line" kernel finish "$linux" "$copy" "$work/Image"
again
printf other > "$copy/usr/initramfs_inc_data"
refused "another initramfs" "initramfs differs" kernel finish "$linux" "$copy" "$work/Image"
(cd "$linux" && find . -type f -exec sha256sum {} + | sort) | cmp -s - "$work/before" ||
	fail "the tree of the installed kernel changed"
echo 'CONFIG_CMDLINE="second"' >> "$linux/.config"
refused "two command lines" "not exactly one" kernel prepare "$linux" "$work/third"

for value in "" 2 yes; do
	refused "OPENDOT_INSTALLER_KERNEL='$value'" "must be 0 or 1" \
		env OPENDOT_INSTALLER_KERNEL="$value" "$repo/tools/build-image.sh" none
	refused "OPENDOT_RELEASE='$value'" "must be 0 or 1" \
		env OPENDOT_RELEASE="$value" "$repo/tools/build-image.sh" none
done
refused "the installer kernel for the stock loader" "requires OpenDot U-Boot" \
	env OPENDOT_INSTALLER_KERNEL=1 OPENDOT_STOCK_LOADER=1 "$repo/tools/build-image.sh" none
if ! python3 -IB "$repo/tools/usb-ids.py" release 2> /dev/null; then
	refused "a release with test numbers" "private tests" \
		env OPENDOT_RELEASE=1 "$repo/tools/build-image.sh" none
fi

echo "test-installer-kernel: $count checks passed"
