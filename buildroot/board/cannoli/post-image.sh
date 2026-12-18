#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
set -eu

BOARD_DIR=$(cd "$(dirname "$0")" && pwd)
ECHO64=$BOARD_DIR/echo64
BOARD=cannoli
IMAGE_OUT=$BINARIES_DIR/$BOARD-612-Image
DTB_OUT=$BINARIES_DIR/mt8519-amazon-$BOARD-ro.dtb
SQFS_OUT=$BINARIES_DIR/system-$BOARD-base.sqfs
MAX_BOOT_A_BYTES=12697600
MAX_SQFS_BYTES=$((24 * 1024 * 1024))

fail() {
	echo "post-image: $*" >&2
	exit 1
}

LINUX_VERSION=$(sed -n 's/^BR2_LINUX_KERNEL_CUSTOM_VERSION_VALUE="\(.*\)"$/\1/p' "$BR2_CONFIG")
LINUX_DIR=$BUILD_DIR/linux-$LINUX_VERSION
KCONFIG=$LINUX_DIR/.config
[ -f "$KCONFIG" ] || fail "no kernel .config at $KCONFIG"
for cfg in CONFIG_MTD_UBI_BLOCK=y CONFIG_SQUASHFS_ZSTD=y CONFIG_ARM_MEDIATEK_CPUFREQ_HW=y \
	CONFIG_MTK_SOC_THERMAL=y CONFIG_TSL2540=y CONFIG_PWM_MEDIATEK=y CONFIG_LEDS_AW210XX=y \
	CONFIG_OVERLAY_FS=y CONFIG_UBIFS_FS=y CONFIG_MT7663S=y CONFIG_CMDLINE_FORCE=y \
	CONFIG_MEDIATEK_WATCHDOG=y CONFIG_WATCHDOG_NOWAYOUT=y CONFIG_BLK_DEV_INITRD=y \
	CONFIG_INITRAMFS_COMPRESSION_ZSTD=y 'CONFIG_INITRAMFS_SOURCE="${BR_BINARIES_DIR}/opendot-stage1.list"' \
	CONFIG_MAGIC_SYSRQ=y CONFIG_SYSCON_REBOOT_MODE=y CONFIG_OPENDOT_BOOTSTATE=y; do
	grep -qxF "$cfg" "$KCONFIG" || fail "$cfg missing in the kernel .config"
done
cmdline=$(sed -n 's/^CONFIG_CMDLINE="\(.*\)"$/\1/p' "$KCONFIG")
case " $cmdline " in *" rdinit=/init "*) ;; *) fail "the forced kernel command line lacks rdinit=/init" ;; esac
case " $cmdline " in *" ubi."* | *" root="*) fail "the forced kernel command line attaches UBI or names a root" ;; esac

list=$(cpio -it --quiet < "$LINUX_DIR/usr/initramfs_data.cpio")
for req in init sbin/opendot-watchdogd bin/busybox usr/sbin/ubiattach usr/sbin/ubiblock \
	lib/ld-musl-aarch64.so.1 dev/console lib/firmware/mediatek/mt7663pr2h.bin \
	lib/firmware/mediatek/mt7663_n9_v3.bin lib/firmware/regulatory.db; do
	printf '%s\n' "$list" | grep -qx "$req" || fail "the built-in initramfs lacks $req"
done
[ "$LINUX_DIR/usr/initramfs_inc_data" -nt "$BINARIES_DIR/opendot-stage1.list" ] ||
	fail "the kernel was built before the current stage-1 list; run make linux-rebuild"
[ "$(head -c 4 "$LINUX_DIR/usr/initramfs_inc_data" | od -An -tx1 | tr -d ' \n')" = 28b52ffd ] ||
	fail "the built-in initramfs is not zstd"

cp "$BINARIES_DIR/Image" "$IMAGE_OUT"

"$HOST_DIR/bin/dtc" -q -I dts -O dtb -i "$ECHO64/dts" -i "$BOARD_DIR" -o "$DTB_OUT" "$BOARD_DIR/mt8519-amazon-$BOARD-ro.dts"
dts=$("$HOST_DIR/bin/dtc" -q -I dtb -O dts "$DTB_OUT")
printf '%s\n' "$dts" | grep -q 'compatible = "amazon,cannoli", "mediatek,mt8519";' || fail "$DTB_OUT is not amazon,cannoli"
printf '%s\n' "$dts" | grep -q 'label = "ubi0";' || fail "$DTB_OUT has no ubi0 partition"
printf '%s\n' "$dts" | grep -q 'reg = <0x340000 0x1fac0000>;' || fail "$DTB_OUT ubi0 is not <0x340000 0x1fac0000>"
writable=$(printf '%s\n' "$dts" | awk '
	/partition@/ { in_part = 1; has_ro = 0; name = $1 }
	in_part && /read-only;/ { has_ro = 1 }
	in_part && /\};/ { if (!has_ro) print name; in_part = 0 }
')
[ -z "$writable" ] || fail "$DTB_OUT has writable MTD partitions: $writable"
opendot_mode=$(printf '%s\n' "$dts" | awk '
	/reboot-mode-opendot \{/ { in_node = 1; next }
	in_node && /\};/ { exit }
	in_node { gsub(/^[ \t]+/, ""); print }
')
for prop in 'compatible = "syscon-reboot-mode";' 'offset = <0x24>;' 'mask = <0xff00>;' 'mode-normal = <0xc000>;' \
	'mode-bootloader = <0xc000>;' 'mode-recovery = <0xc000>;' 'mode-charger = <0xc000>;' \
	'mode-try-a = <0xa100>;' 'mode-try-b = <0xb100>;'; do
	printf '%s\n' "$opendot_mode" | grep -qxF "$prop" || fail "$DTB_OUT reboot-mode-opendot lacks $prop"
done
printf '%s\n' "$dts" | grep -q 'compatible = "opendot,bootstate";' || fail "$DTB_OUT has no opendot,bootstate node"

image_bytes=$(stat -c %s "$IMAGE_OUT")
dtb_bytes=$(stat -c %s "$DTB_OUT")
total=$((image_bytes + dtb_bytes))
[ "$total" -le "$MAX_BOOT_A_BYTES" ] ||
	fail "Image and DTB are $total bytes, more than the $MAX_BOOT_A_BYTES bytes the loader reads from boot_a"
echo "post-image: $IMAGE_OUT $image_bytes bytes"
echo "post-image: $DTB_OUT $dtb_bytes bytes"
echo "post-image: Image + DTB $total bytes, $((MAX_BOOT_A_BYTES - total)) bytes left for the boot_a packaging (limit $MAX_BOOT_A_BYTES)"

cp "$BINARIES_DIR/rootfs.squashfs" "$SQFS_OUT"
[ "$(head -c 4 "$SQFS_OUT")" = hsqs ] || fail "$SQFS_OUT is not SquashFS"
sqfs_bytes=$(stat -c %s "$SQFS_OUT")
[ "$sqfs_bytes" -le "$MAX_SQFS_BYTES" ] || fail "$SQFS_OUT is $sqfs_bytes bytes, the limit is $MAX_SQFS_BYTES"
echo "post-image: $SQFS_OUT $sqfs_bytes bytes (limit $MAX_SQFS_BYTES)"

(
	cd "$BINARIES_DIR"
	sha256sum "$(basename "$IMAGE_OUT")" "$(basename "$DTB_OUT")" "$(basename "$SQFS_OUT")" > SHA256SUMS
)
