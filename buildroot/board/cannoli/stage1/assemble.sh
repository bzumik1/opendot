#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
set -eu

TARGET=$1
SRC=$2
BUSYBOX_CONFIG=$3
LIST=$4
STRIP=$5
ROOT=$SRC/root

BIN_APPLETS="sh awk cat chmod dd dirname find grep mkdir mount mv od readlink rm sha256sum sleep sort tr umount usleep"
SBIN_APPLETS="reboot switch_root"
DIRS="/bin /sbin /etc /etc/opendot /usr /usr/sbin /lib /lib/firmware /lib/firmware/mediatek /dev /proc /sys /run /mnt /mnt/lower /mnt/overlay /mnt/data /newroot"
FIRMWARE="mediatek/mt7663pr2h.bin mediatek/mt7663_n9_v3.bin regulatory.db regulatory.db.p7s"

fail() {
	echo "opendot-stage1: $*" >&2
	exit 1
}

needs_only_libc() {
	extra=$(readelf -d "$1" | awk '/NEEDED/ { gsub(/[][]/, "", $5); print $5 }' | grep -v '^libc\.so$' || true)
	[ -z "$extra" ] || fail "$1 needs libraries stage 1 lacks: $extra"
}

is_static() {
	! readelf -l "$1" | grep -q INTERP
}

stage() {
	install -D -m "$3" "$1" "$ROOT$2"
	echo "file $2 $ROOT$2 $3 0 0"
}

grep -qx CONFIG_SH_IS_ASH=y "$BUSYBOX_CONFIG" || fail "BusyBox sh is not ash"
for applet in $BIN_APPLETS $SBIN_APPLETS ash_test; do
	[ "$applet" = sh ] && continue
	grep -qx "CONFIG_$(echo "$applet" | tr a-z A-Z)=y" "$BUSYBOX_CONFIG" || fail "BusyBox lacks $applet"
done
is_static "$SRC/opendot-watchdogd" || fail "opendot-watchdogd is not static"

rm -rf "$ROOT"
mkdir -p "$ROOT"
echo unbound > "$SRC/system.manifest"
{
	for dir in $DIRS; do
		echo "dir $dir 0755 0 0"
	done
	echo "dir /tmp 1777 0 0"
	echo "nod /dev/console 0600 0 0 c 5 1"
	echo "nod /dev/null 0666 0 0 c 1 3"
	stage "$SRC/init" /init 0755
	stage "$SRC/system.manifest" /etc/opendot/system.manifest 0644
	stage "$SRC/opendot-watchdogd" /sbin/opendot-watchdogd 0755
	stage "$TARGET/bin/busybox" /bin/busybox 0755
	stage "$TARGET/lib/ld-musl-aarch64.so.1" /lib/ld-musl-aarch64.so.1 0755
	echo "slink /lib/libc.so ld-musl-aarch64.so.1 0777 0 0"
	for tool in ubiattach ubiblock; do
		stage "$TARGET/usr/sbin/$tool" "/usr/sbin/$tool" 0755
	done
	for applet in $BIN_APPLETS; do
		echo "slink /bin/$applet busybox 0777 0 0"
	done
	for applet in $SBIN_APPLETS; do
		echo "slink /sbin/$applet ../bin/busybox 0777 0 0"
	done
	for fw in $FIRMWARE; do
		stage "$TARGET/lib/firmware/$fw" "/lib/firmware/$fw" 0644
	done
} > "$LIST.tmp"

for bin in sbin/opendot-watchdogd bin/busybox usr/sbin/ubiattach usr/sbin/ubiblock; do
	$STRIP "$ROOT/$bin"
done
$STRIP --strip-debug "$ROOT/lib/ld-musl-aarch64.so.1"
for bin in bin/busybox usr/sbin/ubiattach usr/sbin/ubiblock; do
	needs_only_libc "$ROOT/$bin"
done
find "$ROOT" -exec touch -h -d "@${SOURCE_DATE_EPOCH:?BR2_REPRODUCIBLE must export SOURCE_DATE_EPOCH}" {} +
mv "$LIST.tmp" "$LIST"
