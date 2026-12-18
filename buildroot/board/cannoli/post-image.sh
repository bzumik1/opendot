#!/bin/sh
set -eu

BOARD_DIR=$(cd "$(dirname "$0")" && pwd)
ECHO64=$BOARD_DIR/echo64
BOARD=cannoli
FIT_DIR=$BINARIES_DIR/fit
INITRD_DIR=$BUILD_DIR/opendot-initramfs
INITRD_OUT=$FIT_DIR/out/initramfs-boot-a.cpio.zst
DTB_OUT=$FIT_DIR/out/mt8519-amazon-$BOARD-flash.dtb
FIT_OUT=$BINARIES_DIR/$BOARD-612-boot-a.itb
SQFS_OUT=$BINARIES_DIR/system-$BOARD-base.sqfs
MAX_FIT_BYTES=$((0xD0B000))
MAX_SQFS_BYTES=$((508 * 258048))
EPOCH=${SOURCE_DATE_EPOCH:?BR2_REPRODUCIBLE must export SOURCE_DATE_EPOCH}

fail() {
	echo "post-image: $*" >&2
	exit 1
}

set -- "$HOST_DIR"/bin/aarch64-*-linux-musl-gcc
[ -x "$1" ] || fail "no aarch64 musl cross compiler in $HOST_DIR/bin"
CROSS_GCC=$1

rm -rf "$FIT_DIR" "$INITRD_DIR"
mkdir -p "$FIT_DIR/configs" "$FIT_DIR/out"
mkdir -p \
	"$INITRD_DIR/bin" "$INITRD_DIR/sbin" "$INITRD_DIR/lib/firmware/mediatek" \
	"$INITRD_DIR/usr/sbin" "$INITRD_DIR/proc" "$INITRD_DIR/sys" \
	"$INITRD_DIR/dev" "$INITRD_DIR/run" "$INITRD_DIR/tmp" \
	"$INITRD_DIR/mnt/lower" "$INITRD_DIR/mnt/overlay" "$INITRD_DIR/mnt/data" \
	"$INITRD_DIR/newroot"
chmod 1777 "$INITRD_DIR/tmp"

cp -L "$TARGET_DIR/lib/ld-musl-aarch64.so.1" "$INITRD_DIR/lib/ld-musl-aarch64.so.1"
ln -s ld-musl-aarch64.so.1 "$INITRD_DIR/lib/libc.so"
cp -L "$TARGET_DIR/bin/busybox" "$INITRD_DIR/bin/busybox"
for tool in ubiattach ubiblock ubiupdatevol; do
	cp -L "$TARGET_DIR/usr/sbin/$tool" "$INITRD_DIR/usr/sbin/$tool"
done
"$CROSS_GCC" -nostdlib -static -s -o "$INITRD_DIR/sbin/reboot-bootloader" "$ECHO64/scripts/reboot-bootloader-arm64.S"

for fw in mediatek/mt7663pr2h.bin mediatek/mt7663_n9_v3.bin regulatory.db regulatory.db.p7s; do
	[ -f "$TARGET_DIR/lib/firmware/$fw" ] || fail "$TARGET_DIR/lib/firmware/$fw missing"
	install -m 0644 "$TARGET_DIR/lib/firmware/$fw" "$INITRD_DIR/lib/firmware/$fw"
done

for bin in bin/busybox usr/sbin/ubiattach usr/sbin/ubiblock usr/sbin/ubiupdatevol; do
	extra=$(readelf -d "$INITRD_DIR/$bin" | awk '/NEEDED/ { gsub(/[][]/, "", $5); print $5 }' | grep -v '^libc\.so$' || true)
	[ -z "$extra" ] || fail "$bin needs libraries the initramfs lacks: $extra"
done

for app in sh ash mount umount mkdir cp cat grep awk sed tr cut head ls sleep usleep chmod chown rm mv ln echo dd base64 sha256sum stat sync stty wc mktemp printf; do
	ln -s /bin/busybox "$INITRD_DIR/bin/$app"
done
for app in switch_root watchdog reboot; do
	ln -s /bin/busybox "$INITRD_DIR/sbin/$app"
done
install -m 0755 "$ECHO64/scripts/stage1-init.sh" "$INITRD_DIR/init"

find "$INITRD_DIR" -exec touch -h -d "@$EPOCH" {} +
(
	cd "$INITRD_DIR"
	find . | LC_ALL=C sort | cpio --create --format=newc --owner=0:0 --reproducible --quiet |
		"$HOST_DIR/bin/zstd" -q -f -19 -T1 -o "$INITRD_OUT"
)
list=$("$HOST_DIR/bin/zstd" -dc "$INITRD_OUT" | cpio -it --quiet | sed 's|^\./||')
for req in init bin/busybox usr/sbin/ubiattach usr/sbin/ubiblock lib/ld-musl-aarch64.so.1 \
	lib/firmware/mediatek/mt7663pr2h.bin lib/firmware/mediatek/mt7663_n9_v3.bin; do
	printf '%s\n' "$list" | grep -qx "$req" || fail "initramfs lacks $req"
done

for app in usleep base64 sha256sum switch_root watchdog stat mktemp; do
	grep -q "^CONFIG_$(echo "$app" | tr 'a-z' 'A-Z')=y$" "$BUILD_DIR"/busybox-*/.config || fail "BusyBox lacks $app"
done

set -- "$BUILD_DIR"/linux-[0-9]*/.config
[ -f "$1" ] || fail "no kernel .config in $BUILD_DIR"
for cfg in CONFIG_MTD_UBI_BLOCK=y CONFIG_SQUASHFS_ZSTD=y CONFIG_ARM_MEDIATEK_CPUFREQ_HW=y \
	CONFIG_MTK_SOC_THERMAL=y CONFIG_TSL2540=y CONFIG_PWM_MEDIATEK=y CONFIG_LEDS_AW210XX=y \
	CONFIG_OVERLAY_FS=y CONFIG_UBIFS_FS=y CONFIG_USB_G_SERIAL=y CONFIG_MT7663S=y; do
	grep -qx "$cfg" "$1" || fail "$cfg missing in the kernel .config"
done
cp "$BINARIES_DIR/Image" "$FIT_DIR/out/Image"

"$HOST_DIR/bin/dtc" -q -I dts -O dtb -i "$ECHO64/dts" -o "$DTB_OUT" "$ECHO64/dts/mt8519-amazon-$BOARD.dts"
dts=$("$HOST_DIR/bin/dtc" -q -I dtb -O dts "$DTB_OUT")
printf '%s\n' "$dts" | grep -q 'label = "ubi0";' || fail "DTB has no ubi0 partition"
printf '%s\n' "$dts" | grep -q 'reg = <0x340000 0x1fac0000>;' || fail "DTB ubi0 is not <0x340000 0x1fac0000>"
rw_parts=$(printf '%s\n' "$dts" | awk '
	/partition@/ { in_part = 1; has_ro = 0; is_ubi = 0; name = $1 }
	in_part && /read-only;/ { has_ro = 1 }
	in_part && /label = "ubi0";/ { is_ubi = 1 }
	in_part && /\};/ { if (!has_ro && !is_ubi) print name; in_part = 0 }
')
[ -z "$rw_parts" ] || fail "DTB has writable MTD partitions besides ubi0: $rw_parts"
printf '%s\n' "$dts" | grep -q 'compatible = "amazon,cannoli", "mediatek,mt8519";' || fail "DTB is not amazon,cannoli"
printf '%s\n' "$dts" | grep -q 'echo64,install-mode = <0x00>;' || fail "DTB lacks echo64,install-mode = <0>"

cp "$BOARD_DIR/$BOARD-612-boot-a.its" "$FIT_DIR/configs/$BOARD-612-boot-a.its"
"$HOST_DIR/bin/mkimage" -f "$FIT_DIR/configs/$BOARD-612-boot-a.its" "$FIT_OUT" > /dev/null
magic=$(od -An -tx1 -N4 "$FIT_OUT" | tr -d ' \n')
[ "$magic" = d00dfeed ] || fail "$FIT_OUT has bad magic $magic"
fit_bytes=$(stat -c %s "$FIT_OUT")
[ "$fit_bytes" -le "$MAX_FIT_BYTES" ] || fail "$FIT_OUT is $fit_bytes bytes, boot_a holds $MAX_FIT_BYTES"

cp "$BINARIES_DIR/rootfs.squashfs" "$SQFS_OUT"
magic=$(head -c 4 "$SQFS_OUT")
[ "$magic" = hsqs ] || fail "$SQFS_OUT is not SquashFS"
sqfs_bytes=$(stat -c %s "$SQFS_OUT")
[ "$sqfs_bytes" -le "$MAX_SQFS_BYTES" ] || fail "$SQFS_OUT is $sqfs_bytes bytes, system_a holds $MAX_SQFS_BYTES"

(
	cd "$BINARIES_DIR"
	sha256sum "$BOARD-612-boot-a.itb" "system-$BOARD-base.sqfs" > SHA256SUMS
)
echo "post-image: $FIT_OUT $fit_bytes bytes (limit $MAX_FIT_BYTES)"
echo "post-image: $SQFS_OUT $sqfs_bytes bytes (limit $MAX_SQFS_BYTES)"
