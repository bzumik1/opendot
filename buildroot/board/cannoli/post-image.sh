#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
set -eu

BOARD_DIR=$(cd "$(dirname "$0")" && pwd)
ECHO64=$BOARD_DIR/echo64
BOARD=cannoli
FIT_DIR=$BINARIES_DIR/fit
STAGE1_DIR=$BUILD_DIR/opendot-initramfs
RAM_DIR=$BUILD_DIR/opendot-ram-rootfs
BOOT_ITS=$BOARD_DIR/$BOARD-612-boot-a.its
BOOT_FIT=$BINARIES_DIR/$BOARD-612-boot-a.itb
RAM_FIT=$BINARIES_DIR/$BOARD-612-ram.itb
SQFS_OUT=$BINARIES_DIR/system-$BOARD-base.sqfs
MAX_BOOT_FIT_BYTES=$((0xD0B000))
MAX_RAM_FIT_BYTES=$((0x48000000 - 0x47000000))
MAX_SQFS_BYTES=$((24 * 1024 * 1024))
EPOCH=${SOURCE_DATE_EPOCH:?BR2_REPRODUCIBLE must export SOURCE_DATE_EPOCH}

fail() {
	echo "post-image: $*" >&2
	exit 1
}

pack_cpio() {
	find "$1" -exec touch -h -d "@$EPOCH" {} +
	(
		cd "$1"
		find . | LC_ALL=C sort | cpio --create --format=newc --owner=0:0 --reproducible --quiet |
			"$HOST_DIR/bin/zstd" -q -f -19 -T1 -o "$2"
	)
	"$HOST_DIR/bin/zstd" -dc "$2" | cpio -it --quiet | sed 's|^\./||'
}

require_entries() {
	list=$1
	shift
	for req in "$@"; do
		printf '%s\n' "$list" | grep -qx "$req" || fail "initramfs lacks $req"
	done
}

compile_dtb() {
	"$HOST_DIR/bin/dtc" -q -I dts -O dtb -i "$ECHO64/dts" -i "$BOARD_DIR" -o "$2" "$1"
	dts=$("$HOST_DIR/bin/dtc" -q -I dtb -O dts "$2")
	printf '%s\n' "$dts" | grep -q 'label = "ubi0";' || fail "$2 has no ubi0 partition"
	printf '%s\n' "$dts" | grep -q 'reg = <0x340000 0x1fac0000>;' || fail "$2 ubi0 is not <0x340000 0x1fac0000>"
	printf '%s\n' "$dts" | grep -q 'compatible = "amazon,cannoli", "mediatek,mt8519";' || fail "$2 is not amazon,cannoli"
	printf '%s\n' "$dts" | grep -q 'echo64,install-mode = <0x00>;' || fail "$2 lacks echo64,install-mode = <0>"
	printf '%s\n' "$dts" | awk -v writable_ubi="$3" '
		/partition@/ { in_part = 1; has_ro = 0; is_ubi = 0; name = $1 }
		in_part && /read-only;/ { has_ro = 1 }
		in_part && /label = "ubi0";/ { is_ubi = 1 }
		in_part && /\};/ { if (!has_ro && !(is_ubi && writable_ubi)) print name; in_part = 0 }
	'
}

make_fit() {
	its=$FIT_DIR/configs/$(basename "$2" .itb).its
	cp "$1" "$its"
	"$HOST_DIR/bin/mkimage" -f "$its" "$2" > /dev/null
	magic=$(od -An -tx1 -N4 "$2" | tr -d ' \n')
	[ "$magic" = d00dfeed ] || fail "$2 has bad magic $magic"
	bytes=$(stat -c %s "$2")
	[ "$bytes" -le "$3" ] || fail "$2 is $bytes bytes, the limit is $3"
	echo "post-image: $2 $bytes bytes (limit $3)"
}

CROSS_GCC=$HOST_DIR/bin/aarch64-linux-gcc
[ -x "$CROSS_GCC" ] || fail "no aarch64 cross compiler at $CROSS_GCC"

LINUX_VERSION=$(sed -n 's/^BR2_LINUX_KERNEL_CUSTOM_VERSION_VALUE="\(.*\)"$/\1/p' "$BR2_CONFIG")
KCONFIG=$BUILD_DIR/linux-$LINUX_VERSION/.config
[ -f "$KCONFIG" ] || fail "no kernel .config at $KCONFIG"
set -- "$BUILD_DIR"/busybox-*/.config
[ "$#" -eq 1 ] && [ -f "$1" ] || fail "expected one BusyBox build in $BUILD_DIR"
BUSYBOX_CONFIG=$1
for cfg in CONFIG_MTD_UBI_BLOCK=y CONFIG_SQUASHFS_ZSTD=y CONFIG_ARM_MEDIATEK_CPUFREQ_HW=y \
	CONFIG_MTK_SOC_THERMAL=y CONFIG_TSL2540=y CONFIG_PWM_MEDIATEK=y CONFIG_LEDS_AW210XX=y \
	CONFIG_OVERLAY_FS=y CONFIG_UBIFS_FS=y CONFIG_USB_G_SERIAL=y CONFIG_MT7663S=y \
	CONFIG_RD_ZSTD=y CONFIG_CMDLINE_FORCE=y; do
	grep -qx "$cfg" "$KCONFIG" || fail "$cfg missing in the kernel .config"
done
grep '^CONFIG_CMDLINE=' "$KCONFIG" | grep -q 'ubi\.' && fail "the forced kernel command line attaches UBI"

for app in usleep base64 sha256sum switch_root watchdog stat mktemp; do
	grep -q "^CONFIG_$(echo "$app" | tr 'a-z' 'A-Z')=y$" "$BUSYBOX_CONFIG" || fail "BusyBox lacks $app"
done

rm -rf "$FIT_DIR" "$STAGE1_DIR" "$RAM_DIR"
mkdir -p "$FIT_DIR/configs" "$FIT_DIR/out"
cp "$BINARIES_DIR/Image" "$FIT_DIR/out/Image"

mkdir -p \
	"$STAGE1_DIR/bin" "$STAGE1_DIR/sbin" "$STAGE1_DIR/lib/firmware/mediatek" \
	"$STAGE1_DIR/usr/sbin" "$STAGE1_DIR/proc" "$STAGE1_DIR/sys" \
	"$STAGE1_DIR/dev" "$STAGE1_DIR/run" "$STAGE1_DIR/tmp" \
	"$STAGE1_DIR/mnt/lower" "$STAGE1_DIR/mnt/overlay" "$STAGE1_DIR/mnt/data" \
	"$STAGE1_DIR/newroot"
chmod 1777 "$STAGE1_DIR/tmp"
cp -L "$TARGET_DIR/lib/ld-musl-aarch64.so.1" "$STAGE1_DIR/lib/ld-musl-aarch64.so.1"
ln -s ld-musl-aarch64.so.1 "$STAGE1_DIR/lib/libc.so"
cp -L "$TARGET_DIR/bin/busybox" "$STAGE1_DIR/bin/busybox"
for tool in ubiattach ubiblock ubiupdatevol; do
	cp -L "$TARGET_DIR/usr/sbin/$tool" "$STAGE1_DIR/usr/sbin/$tool"
done
"$CROSS_GCC" -nostdlib -static -s -o "$STAGE1_DIR/sbin/reboot-bootloader" "$ECHO64/scripts/reboot-bootloader-arm64.S"
for fw in mediatek/mt7663pr2h.bin mediatek/mt7663_n9_v3.bin regulatory.db regulatory.db.p7s; do
	[ -f "$TARGET_DIR/lib/firmware/$fw" ] || fail "$TARGET_DIR/lib/firmware/$fw missing"
	install -m 0644 "$TARGET_DIR/lib/firmware/$fw" "$STAGE1_DIR/lib/firmware/$fw"
done
for bin in bin/busybox usr/sbin/ubiattach usr/sbin/ubiblock usr/sbin/ubiupdatevol; do
	extra=$(readelf -d "$STAGE1_DIR/$bin" | awk '/NEEDED/ { gsub(/[][]/, "", $5); print $5 }' | grep -v '^libc\.so$' || true)
	[ -z "$extra" ] || fail "$bin needs libraries the initramfs lacks: $extra"
done
for app in sh ash mount umount mkdir cp cat grep awk sed tr cut head ls sleep usleep chmod chown rm mv ln echo dd base64 sha256sum stat sync stty wc mktemp printf; do
	ln -s /bin/busybox "$STAGE1_DIR/bin/$app"
done
for app in switch_root watchdog reboot; do
	ln -s /bin/busybox "$STAGE1_DIR/sbin/$app"
done
install -m 0755 "$ECHO64/scripts/stage1-init.sh" "$STAGE1_DIR/init"
list=$(pack_cpio "$STAGE1_DIR" "$FIT_DIR/out/initramfs-boot-a.cpio.zst")
require_entries "$list" init bin/busybox usr/sbin/ubiattach usr/sbin/ubiblock lib/ld-musl-aarch64.so.1 \
	lib/firmware/mediatek/mt7663pr2h.bin lib/firmware/mediatek/mt7663_n9_v3.bin

rw_parts=$(compile_dtb "$ECHO64/dts/mt8519-amazon-$BOARD.dts" "$FIT_DIR/out/mt8519-amazon-$BOARD-flash.dtb" 1)
[ -z "$rw_parts" ] || fail "flash DTB has writable MTD partitions besides ubi0: $rw_parts"
make_fit "$BOOT_ITS" "$BOOT_FIT" "$MAX_BOOT_FIT_BYTES"

cp "$BINARIES_DIR/rootfs.squashfs" "$SQFS_OUT"
[ "$(head -c 4 "$SQFS_OUT")" = hsqs ] || fail "$SQFS_OUT is not SquashFS"
sqfs_bytes=$(stat -c %s "$SQFS_OUT")
[ "$sqfs_bytes" -le "$MAX_SQFS_BYTES" ] || fail "$SQFS_OUT is $sqfs_bytes bytes, the limit is $MAX_SQFS_BYTES"
echo "post-image: $SQFS_OUT $sqfs_bytes bytes (limit $MAX_SQFS_BYTES)"

"$HOST_DIR/bin/unsquashfs" -q -n -no-xattrs -d "$RAM_DIR" "$SQFS_OUT" > /dev/null
sed -n 's/^mtd,\.\///p' "$BUILD_DIR/packages-file-list.txt" | while read -r path; do
	rm -f "$RAM_DIR/$path"
done
install -m 0755 "$BOARD_DIR/ram-init" "$RAM_DIR/init"
list=$(pack_cpio "$RAM_DIR" "$FIT_DIR/out/rootfs-ram.cpio.zst")
require_entries "$list" init sbin/init bin/busybox usr/bin/opendot-agent lib/firmware/mediatek/mt7663pr2h.bin
nand_tools=$(printf '%s\n' "$list" | grep -E '(^|/)(ubi[a-z0-9]*|flash_[a-z]+|flashcp|nand[a-z]+|mtd_debug)$' || true)
[ -z "$nand_tools" ] || fail "RAM rootfs still has NAND tools: $nand_tools"

rw_parts=$(compile_dtb "$BOARD_DIR/mt8519-amazon-$BOARD-ram.dts" "$FIT_DIR/out/mt8519-amazon-$BOARD-ram.dtb" "")
[ -z "$rw_parts" ] || fail "RAM DTB has writable MTD partitions: $rw_parts"
sed -e 's|initramfs-boot-a\.cpio\.zst|rootfs-ram.cpio.zst|' \
	-e "s|mt8519-amazon-$BOARD-flash\.dtb|mt8519-amazon-$BOARD-ram.dtb|" \
	-e 's|flash boot_a FIT|RAM-only FIT|' \
	"$BOOT_ITS" > "$BUILD_DIR/$BOARD-612-ram.its"
make_fit "$BUILD_DIR/$BOARD-612-ram.its" "$RAM_FIT" "$MAX_RAM_FIT_BYTES"

(
	cd "$BINARIES_DIR"
	sha256sum "$(basename "$BOOT_FIT")" "$(basename "$SQFS_OUT")" "$(basename "$RAM_FIT")" > SHA256SUMS
)
