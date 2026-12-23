#!/bin/sh
set -eu
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
work=${GUARD_OUT:-$repo/out/ubi-guard}
tarball=${GUARD_TARBALL:-$repo/out/dl/linux/linux-6.12.120.tar.xz}
lock=${GUARD_LOCK:-$work/build.lock}
image=${LAB_KERNEL_IMAGE:-sha256:9eaaac8a5335bf784369ac11e5737a00240462e10c50393c3d41dcdb110cc9df}
patch=${GUARD_PATCH:-$repo/buildroot/patches/linux/0018-mtd-ubi-opendot-slot-write-guard.patch}
uboot_patch=$repo/buildroot/patches/linux/0019-mtd-ubi-opendot-uboot-slot-update.patch
layout_patch=$repo/tools/uboot-ota-qemu/synthnand-cannoli.patch
lab=$repo/bootctl-ubi/lab
machine_patch=$lab/cannoli/synthnand.patch
jobs=${GUARD_JOBS:-6}
variants=${*:-guarded unguarded}
want=$(awk '$3 == "linux-6.12.120.tar.xz" { print $2 }' "$repo/buildroot/patches/linux/linux.hash")
echo "$want  $tarball" | sha256sum -c -
key() { sed -e 's/^# //' -e 's/ is not set$//' -e 's/=.*//' "$1"; }
mkdir -p "$work"
key "$here/kernel.config" > "$work/local.keys"
merged=$work/kernel.merged.config
while IFS= read -r line; do
	k=$(printf '%s\n' "$line" | sed -e 's/^# //' -e 's/ is not set$//' -e 's/=.*//')
	grep -qxF "$k" "$work/local.keys" || printf '%s\n' "$line"
done < "$lab/kernel.config" > "$merged"
cat "$here/kernel.config" >> "$merged"
for v in $variants; do
	uboot=n userdata=n
	case $v in
	guarded | unguarded) ;;
	uboot) uboot=y ;;
	userdata) userdata=y ;;
	both) uboot=y userdata=y ;;
	*)
		echo "unknown variant $v" >&2
		exit 2
		;;
	esac
	dir=$work/kernel-$v
	set -- "$patch" "$lab/synthnand.c"
	[ "$uboot" = n ] || set -- "$@" "$uboot_patch" "$layout_patch" "$machine_patch"
	stamp=$(sha256sum "$@" | sha256sum | cut -d" " -f1)
	if [ -d "$dir/tree" ] && [ "$(cat "$dir/stamp" 2> /dev/null)" != "$stamp" ]; then
		rm -rf "$dir"
	fi
	if [ ! -d "$dir/tree" ]; then
		rm -rf "$dir.new"
		mkdir -p "$dir.new/tree" "$dir.new/out"
		tar -C "$dir.new/tree" --strip-components 1 -xf "$tarball"
		if [ "$v" != unguarded ]; then
			patch -p1 -F0 --no-backup-if-mismatch -d "$dir.new/tree" < "$patch"
		fi
		cp "$lab/synthnand.c" "$dir.new/tree/drivers/mtd/synthnand.c"
		if [ "$uboot" = y ]; then
			patch -p1 -F0 --no-backup-if-mismatch -d "$dir.new/tree" < "$uboot_patch"
			patch -p1 -F0 --no-backup-if-mismatch -d "$dir.new/tree" < "$layout_patch"
			patch -p1 -F0 --no-backup-if-mismatch -d "$dir.new/tree" < "$machine_patch"
		fi
		echo "obj-y += synthnand.o" >> "$dir.new/tree/drivers/mtd/Makefile"
		echo "$stamp" > "$dir.new/stamp"
		mv "$dir.new" "$dir"
	fi
	cp "$merged" "$dir/fragment.config"
	if [ "$v" != unguarded ]; then
		echo CONFIG_MTD_UBI_OPENDOT_GUARD=y >> "$dir/fragment.config"
	fi
	if [ "$uboot" = y ]; then
		echo CONFIG_MTD_UBI_OPENDOT_GUARD_UBOOT=y >> "$dir/fragment.config"
	fi
	if [ "$userdata" = y ]; then
		echo CONFIG_MTD_UBI_OPENDOT_GUARD_USERDATA=y >> "$dir/fragment.config"
	fi
	flock "$lock" docker run --rm --name "guard-kernel-$v" --pull=never --network none \
		--cpus "$jobs" --memory 3g --cap-drop ALL --security-opt no-new-privileges --user 0 \
		-v "$dir:/w" --entrypoint nice "$image" -n 19 sh -euc '
		tree=/w/tree out=/w/out
		export ARCH=arm64 CROSS_COMPILE=aarch64-linux-gnu- KBUILD_BUILD_TIMESTAMP=@0 KBUILD_BUILD_USER=lab KBUILD_BUILD_HOST=lab KBUILD_BUILD_VERSION=1
		make -s -C "$tree" O="$out" allnoconfig
		cat /w/fragment.config >> "$out/.config"
		make -s -C "$tree" O="$out" olddefconfig
		while IFS= read -r line; do
			grep -qxF "$line" "$out/.config" || { echo "missing $line"; exit 1; }
		done < /w/fragment.config
		for off in NET PCI MODULES VIRTIO_MMIO MTD_UBI_FASTMAP MTD_BLOCK MTD_BLOCK_RO; do
			! grep -q "^CONFIG_$off=" "$out/.config" || { echo "unexpected CONFIG_$off"; exit 1; }
		done
		grep -qx CONFIG_UBIFS_FS=y "$out/.config"
		grep -qx CONFIG_MTD_UBI_BLOCK=y "$out/.config"
		make -C "$tree" O="$out" -j'"$jobs"' Image
	' > "$dir/build.log" 2>&1 || { tail -n 40 "$dir/build.log"; exit 1; }
	if [ "$uboot" = y ]; then
		grep -qx CONFIG_MTD_UBI_OPENDOT_GUARD_UBOOT=y "$dir/out/.config"
	elif grep -q '^CONFIG_MTD_UBI_OPENDOT_GUARD_UBOOT=' "$dir/out/.config"; then
		echo "$v: the U-Boot slot update is enabled" >&2
		exit 1
	fi
	if [ "$v" != unguarded ]; then
		grep -qx CONFIG_MTD_UBI_OPENDOT_GUARD=y "$dir/out/.config"
		if [ "$userdata" = y ]; then
			grep -qx CONFIG_MTD_UBI_OPENDOT_GUARD_USERDATA=y "$dir/out/.config"
		elif grep -q '^CONFIG_MTD_UBI_OPENDOT_GUARD_USERDATA=' "$dir/out/.config"; then
			echo "$v: writes to userdata are enabled" >&2
			exit 1
		fi
	elif grep -q '^CONFIG_MTD_UBI_OPENDOT_GUARD=' "$dir/out/.config"; then
		echo "$v: the write guard is enabled" >&2
		exit 1
	fi
	sha256sum "$dir/out/arch/arm64/boot/Image"
	sha256sum "$dir/out/.config"
done
