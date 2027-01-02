#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
set -eu

BOARD_DIR=$(cd "$(dirname "$0")" && pwd)
ECHO64=$BOARD_DIR/echo64
BOARD=cannoli
IMAGE_OUT=$BINARIES_DIR/$BOARD-612-Image
DTB_OUT=$BINARIES_DIR/mt8519-amazon-$BOARD-ro.dtb
RAM_DTB_OUT=$BINARIES_DIR/mt8519-amazon-$BOARD-ram.dtb
INSTALLER_OUT=$BINARIES_DIR/$BOARD-612-installer-Image
SQFS_OUT=$BINARIES_DIR/system-$BOARD-base.sqfs
MANIFEST_OUT=$BINARIES_DIR/system-$BOARD-base.manifest
MAX_BOOT_A_BYTES=12697600
MAX_SQFS_BYTES=$((24 * 1024 * 1024))

fail() {
	echo "post-image: $*" >&2
	exit 1
}

writable_partitions() {
	awk '
		/partition@/ { in_part = 1; has_ro = 0; name = $1 }
		in_part && /read-only;/ { has_ro = 1 }
		in_part && /\};/ { if (!has_ro) print name; in_part = 0 }
	'
}

LINUX_VERSION=$(sed -n 's/^BR2_LINUX_KERNEL_CUSTOM_VERSION_VALUE="\(.*\)"$/\1/p' "$BR2_CONFIG")
LINUX_DIR=$BUILD_DIR/linux-$LINUX_VERSION
KCONFIG=$LINUX_DIR/.config
[ -f "$KCONFIG" ] || fail "no kernel .config at $KCONFIG"
sh "$BOARD_DIR/check-mute-diag.sh" "$KCONFIG" "$BINARIES_DIR/Image"
for cfg in CONFIG_SND_SOC_MT8519_MENDOCINO=y CONFIG_SND_SOC_MAX98396=y \
	CONFIG_MTD_UBI_BLOCK=y CONFIG_SQUASHFS_ZSTD=y CONFIG_ARM_MEDIATEK_CPUFREQ_HW=y \
	CONFIG_MTK_SOC_THERMAL=y CONFIG_TSL2540=y CONFIG_PWM_MEDIATEK=y CONFIG_LEDS_AW210XX=y \
	CONFIG_LEDS_CLASS_MULTICOLOR=y CONFIG_LEDS_IS31FL3246=y CONFIG_LEDS_LP50XX=y '# CONFIG_LEDS_TRIGGERS is not set' \
	CONFIG_OVERLAY_FS=y CONFIG_UBIFS_FS=y CONFIG_MT7663S=y CONFIG_CMDLINE_FORCE=y \
	CONFIG_MEDIATEK_WATCHDOG=y CONFIG_WATCHDOG_NOWAYOUT=y CONFIG_BLK_DEV_INITRD=y \
	CONFIG_INITRAMFS_COMPRESSION_ZSTD=y 'CONFIG_INITRAMFS_SOURCE="${BR_BINARIES_DIR}/opendot-stage1.list"' \
	CONFIG_MAGIC_SYSRQ=y CONFIG_SYSCON_REBOOT_MODE=y CONFIG_OPENDOT_BOOTSTATE=y CONFIG_MTD_UBI_OPENDOT_GUARD=y \
	'# CONFIG_CFG80211_DEFAULT_PS is not set'; do
	grep -qxF "$cfg" "$KCONFIG" || fail "$cfg missing in the kernel .config"
done
for cfg in CONFIG_MTD_BLOCK CONFIG_MTD_BLOCK_RO CONFIG_MTD_UBI_GLUEBI CONFIG_MTD_UBI_FASTMAP CONFIG_MTD_BLKDEVS \
	CONFIG_MTD_OOPS CONFIG_MTD_PSTORE CONFIG_MTD_SWAP CONFIG_MTD_PARTITIONED_MASTER CONFIG_JFFS2_FS CONFIG_SPI_SPIDEV \
	CONFIG_MTD_UBI_FAULT_INJECTION CONFIG_MODULES CONFIG_KEXEC CONFIG_KEXEC_FILE; do
	! grep -Eq "^${cfg}=[ym]$" "$KCONFIG" || fail "$cfg is set in the kernel .config, which the OpenDot write guard does not allow"
done
sh "$BOARD_DIR/check-writable-data.sh" "$KCONFIG" "$BINARIES_DIR/Image"
sh "$BOARD_DIR/check-uboot-updates.sh" "$KCONFIG" "$BINARIES_DIR/Image"
cmdline=$(sed -n 's/^CONFIG_CMDLINE="\(.*\)"$/\1/p' "$KCONFIG")
case " $cmdline " in *" rdinit=/init "*) ;; *) fail "the forced kernel command line lacks rdinit=/init" ;; esac
case " $cmdline " in *" panic=5 "*) ;; *) fail "the forced kernel command line lacks panic=5" ;; esac
case " $cmdline " in *" ubi."* | *" root="*) fail "the forced kernel command line attaches UBI or names a root" ;; esac

list=$(cpio -it --quiet < "$LINUX_DIR/usr/initramfs_data.cpio")
for req in init etc/opendot/system.manifest sbin/opendot-watchdogd bin/busybox usr/sbin/ubiattach usr/sbin/ubiblock \
	lib/ld-musl-aarch64.so.1 dev/console lib/firmware/mediatek/mt7663pr2h.bin \
	lib/firmware/mediatek/mt7663_n9_v3.bin lib/firmware/regulatory.db; do
	printf '%s\n' "$list" | grep -qx "$req" || fail "the built-in initramfs lacks $req"
done
# shellcheck disable=SC3013
[ "$LINUX_DIR/usr/initramfs_inc_data" -nt "$BINARIES_DIR/opendot-stage1.list" ] ||
	fail "the kernel was built before the current stage-1 list; run make all"
[ "$(head -c 4 "$LINUX_DIR/usr/initramfs_inc_data" | od -An -tx1 | tr -d ' \n')" = 28b52ffd ] ||
	fail "the built-in initramfs is not zstd"

for symbol in ubi_opendot_guard_allows ubi_opendot_guard_allows_change ubi_opendot_guard_movable \
	mendocino_late_probe mendocino_etdm_startup mendocino_etdm_prepare max98396_enable_slot max98396_latch_off \
	max98396_speaker_visible max98396_component_probe max98396_component_remove max98396_stop max98396_shutdown max98396_monitor \
	opendot_sync_show opendot_temperatures_show tsl2540_read_raw; do
	grep -Eq " [tT] ${symbol}([.]|$)" "$LINUX_DIR/System.map" ||
		fail "missing $symbol in System.map, rebuild Linux from clean sources"
done
LC_ALL=C grep -aqF 'OpenDot limits verified on' "$BINARIES_DIR/Image" ||
	fail "kernel lacks the OpenDot amplifier limits"
LC_ALL=C grep -aqF 'OpenDot Safe Mode and ramp switches are read-only' "$BINARIES_DIR/Image" ||
	fail "kernel lacks read-only speaker switches"
[ ! -e "$TARGET_DIR/etc/init.d/S45audio" ] || fail "stale audio startup script in target"

cp "$BINARIES_DIR/Image" "$IMAGE_OUT"
sh "$BOARD_DIR/check-cmdline.sh" "$cmdline" "$IMAGE_OUT"
sh "$BOARD_DIR/check-slot-guard.sh" with "$IMAGE_OUT"
installer_sums=
case "${OPENDOT_INSTALLER_KERNEL-0}" in
0) [ ! -e "$INSTALLER_OUT" ] || fail "$INSTALLER_OUT is left over from another build" ;;
1)
	sh "$BOARD_DIR/check-cmdline.sh" "$cmdline" "$IMAGE_OUT" "$INSTALLER_OUT"
	sh "$BOARD_DIR/check-slot-guard.sh" without "$INSTALLER_OUT"
	installer_sums=$(basename "$INSTALLER_OUT")
	;;
*) fail "OPENDOT_INSTALLER_KERNEL must be 0 or 1" ;;
esac

policy=uboot
dtb_source=ro
expected_writable=partition@340000
if grep -qx BR2_PACKAGE_OPENDOT_STAGE1_STOCK_LOADER=y "$BR2_CONFIG"; then
	policy=stock-loader
	dtb_source=ram
	expected_writable=
	echo "post-image: development build for the stock loader, not for a production slot" >&2
fi

"$HOST_DIR/bin/dtc" -q -I dts -O dtb -i "$ECHO64/dts" -i "$BOARD_DIR" -o "$DTB_OUT" "$BOARD_DIR/mt8519-amazon-$BOARD-$dtb_source.dts"
PATH="$HOST_DIR/bin:$PATH" sh "$BOARD_DIR/check-chosen.sh" "$DTB_OUT"
dts=$("$HOST_DIR/bin/dtc" -q -I dtb -O dts "$DTB_OUT")
printf '%s\n' "$dts" | grep -q 'compatible = "amazon,cannoli", "mediatek,mt8519";' || fail "$DTB_OUT is not amazon,cannoli"
printf '%s\n' "$dts" | grep -q 'label = "ubi0";' || fail "$DTB_OUT has no ubi0 partition"
printf '%s\n' "$dts" | grep -q 'reg = <0x340000 0x1fac0000>;' || fail "$DTB_OUT ubi0 is not <0x340000 0x1fac0000>"
writable=$(printf '%s\n' "$dts" | writable_partitions)
[ "$writable" = "$expected_writable" ] ||
	fail "$DTB_OUT for the $policy slot policy must have '$expected_writable' as its writable partition, not '$writable'"
wdt=$(printf '%s\n' "$dts" | awk '
	/^\t*watchdog@10007000 \{$/ { in_wdt = 1; depth = 0; next }
	!in_wdt { next }
	/ \{$/ { if (++depth == 1) node = $1; next }
	/^\t*\};$/ { if (depth-- == 0) exit; next }
	depth == 1 && NF { sub(/^[ \t]+/, ""); print node " " $0 }
')
for entry in 'reboot-mode compatible = "syscon-reboot-mode";' 'reboot-mode offset = <0x24>;' 'reboot-mode mask = <0x0f>;' \
	'reboot-mode-opendot compatible = "syscon-reboot-mode";' 'reboot-mode-opendot offset = <0x24>;' \
	'reboot-mode-opendot mask = <0xff00>;' 'reboot-mode-opendot mode-normal = <0xc000>;' \
	'reboot-mode-opendot mode-bootloader = <0xc100>;' 'reboot-mode-opendot mode-recovery = <0xc000>;' \
	'reboot-mode-opendot mode-charger = <0xc000>;' 'reboot-mode-opendot mode-try-a = <0xa100>;' \
	'reboot-mode-opendot mode-try-b = <0xb100>;' 'reboot-mode-opendot status = "disabled";' \
	'bootstate compatible = "opendot,bootstate";' 'bootstate status = "disabled";'; do
	printf '%s\n' "$wdt" | grep -qxF "$entry" || fail "$DTB_OUT watchdog@10007000 lacks $entry"
done
"$BOARD_DIR/check-sound-dtb.sh" "$HOST_DIR/bin/dtc" "$DTB_OUT" || fail "$DTB_OUT /sound does not carry the OpenDot amplifier limits"

"$HOST_DIR/bin/dtc" -q -I dts -O dtb -i "$ECHO64/dts" -i "$BOARD_DIR" -o "$RAM_DTB_OUT" "$BOARD_DIR/mt8519-amazon-$BOARD-ram.dts"
PATH="$HOST_DIR/bin:$PATH" sh "$BOARD_DIR/check-chosen.sh" "$RAM_DTB_OUT"
"$BOARD_DIR/check-sound-dtb.sh" "$HOST_DIR/bin/dtc" "$RAM_DTB_OUT" --playback-disabled ||
	fail "$RAM_DTB_OUT /sound does not carry the OpenDot amplifier limits or enables playback"
ram_writable=$("$HOST_DIR/bin/dtc" -q -I dtb -O dts "$RAM_DTB_OUT" | writable_partitions)
[ -z "$ram_writable" ] || fail "$RAM_DTB_OUT has writable MTD partitions: $ram_writable"
ro_sorted=$("$HOST_DIR/bin/dtc" -q -I dtb -O dts -s "$DTB_OUT" |
	grep -vx -e '[[:space:]]*read-only;' -e '[[:space:]]*opendot,playback-enabled;')
ram_sorted=$("$HOST_DIR/bin/dtc" -q -I dtb -O dts -s "$RAM_DTB_OUT" | grep -vx '[[:space:]]*read-only;')
[ "$ro_sorted" = "$ram_sorted" ] || fail "$DTB_OUT and $RAM_DTB_OUT differ in more than read-only and the playback property"

image_bytes=$(stat -c %s "$IMAGE_OUT")
dtb_bytes=$(stat -c %s "$DTB_OUT")
total=$((image_bytes + dtb_bytes))
[ "$total" -le "$MAX_BOOT_A_BYTES" ] ||
	fail "Image and DTB are $total bytes, more than the $MAX_BOOT_A_BYTES bytes the loader reads from boot_a"
echo "post-image: $IMAGE_OUT $image_bytes bytes"
echo "post-image: $DTB_OUT $dtb_bytes bytes"
echo "post-image: $RAM_DTB_OUT $(stat -c %s "$RAM_DTB_OUT") bytes"
echo "post-image: Image + DTB $total bytes, $((MAX_BOOT_A_BYTES - total)) bytes left for the boot_a packaging (limit $MAX_BOOT_A_BYTES)"

confirmers=$(grep -rlF 'opendot/reachable' "$TARGET_DIR" 2> /dev/null || true)
[ ! -e "$TARGET_DIR/run/opendot/reachable" ] || fail "the rootfs ships run/opendot/reachable"
[ -z "$confirmers" ] || fail "the rootfs names opendot/reachable, which only a remote login may create: $confirmers"

cp "$BINARIES_DIR/rootfs.squashfs" "$SQFS_OUT"
[ "$(head -c 4 "$SQFS_OUT")" = hsqs ] || fail "$SQFS_OUT is not SquashFS"
sqfs_bytes=$(stat -c %s "$SQFS_OUT")
[ "$sqfs_bytes" -le "$MAX_SQFS_BYTES" ] || fail "$SQFS_OUT is $sqfs_bytes bytes, the limit is $MAX_SQFS_BYTES"
echo "post-image: $SQFS_OUT $sqfs_bytes bytes (limit $MAX_SQFS_BYTES)"

PATH="$HOST_DIR/bin:$PATH" sh "$BOARD_DIR/stage1/check-binding.sh" "$IMAGE_OUT" "$LINUX_DIR/System.map" \
	"$LINUX_DIR/usr/initramfs_inc_data" "$SQFS_OUT" "$policy" "$BUILD_DIR/opendot-stage1"
sh "$BOARD_DIR/stage1/system-manifest.sh" "$SQFS_OUT" "$policy" | cmp -s - "$MANIFEST_OUT" ||
	fail "$MANIFEST_OUT does not describe $SQFS_OUT"
sh "$BOARD_DIR/stage1/check-watchdog.sh" "$KCONFIG" "$LINUX_DIR/System.map" "$IMAGE_OUT"
echo "post-image: $IMAGE_OUT accepts only $SQFS_OUT (slot policy $policy)"

(
	cd "$BINARIES_DIR"
	sha256sum "$(basename "$IMAGE_OUT")" "$(basename "$DTB_OUT")" "$(basename "$RAM_DTB_OUT")" \
		"$(basename "$SQFS_OUT")" "$(basename "$MANIFEST_OUT")" ${installer_sums:+"$installer_sums"} > SHA256SUMS
)
