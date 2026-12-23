#!/bin/sh
set -eu
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
lab=$repo/bootctl-ubi/lab
out=${EBCH_OUT:-$repo/out/ota-ebch-qemu}
name=${1:?usage: build-kernel.sh guard|plain linux-6.12.120.tar.xz [GUARD_PATCH]}
archive=${2:?usage: build-kernel.sh guard|plain linux-6.12.120.tar.xz [GUARD_PATCH]}
guard=${3:-$repo/buildroot/patches/linux/0018-mtd-ubi-opendot-slot-write-guard.patch}
image=${LAB_KERNEL_IMAGE:-sha256:9eaaac8a5335bf784369ac11e5737a00240462e10c50393c3d41dcdb110cc9df}
jobs=${LAB_KERNEL_JOBS:-4}
case $name in
guard) [ -s "$guard" ] || { echo "no write guard patch $guard" >&2; exit 1; } ;;
plain) guard= ;;
*) echo "the kernel is guard or plain" >&2; exit 2 ;;
esac
userdata=${LAB_GUARD_OPTIONS:-}
case $userdata in
'' | userdata) ;;
*) echo "the only guard option of this lab is userdata" >&2; exit 2 ;;
esac
work=$out/kernel-$name
[ ! -e "$work" ] || { echo "$work already exists; it is not overwritten" >&2; exit 1; }
export LAB_NET_OUT="$work"
sh "$lab/prepare-kernel-net.sh" "$archive"
[ -z "$guard" ] || patch -p1 -F0 --no-backup-if-mismatch -d "$work/linux" < "$guard"
patch -p1 -F0 --no-backup-if-mismatch -d "$work/linux" < "$lab/cannoli/synthnand.patch"
patch -p1 -F0 --no-backup-if-mismatch -d "$work/linux" < "$here/synthnand-layout.patch"
mkdir -p "$work/kernel/out"
docker run --rm --name "${LAB_NAME:-ebch-kernel-$name}" --pull=never --network=none --cpus "$jobs" --memory 3g \
	--cap-drop ALL --security-opt no-new-privileges --user 0 -e JOBS="$jobs" -e GUARD="$guard" -e USERDATA="$userdata" \
	-v "$work/linux:/tree:ro" -v "$work/kernel:/w" -v "$lab:/lab:ro" --entrypoint nice "$image" -n 19 sh -euc '
	tree=/tree out=/w/out
	export ARCH=arm64 CROSS_COMPILE=aarch64-linux-gnu- KBUILD_BUILD_TIMESTAMP=@0 KBUILD_BUILD_USER=lab KBUILD_BUILD_HOST=lab KBUILD_BUILD_VERSION=1
	make -s -C "$tree" O="$out" allnoconfig
	grep -v "^CONFIG_LOCALVERSION=" /lab/kernel.config >> "$out/.config"
	cat /lab/kernel-net.config >> "$out/.config"
	[ -z "$GUARD" ] || echo CONFIG_MTD_UBI_OPENDOT_GUARD=y >> "$out/.config"
	[ -z "$GUARD" ] || [ -z "$USERDATA" ] || echo CONFIG_MTD_UBI_OPENDOT_GUARD_USERDATA=y >> "$out/.config"
	make -s -C "$tree" O="$out" olddefconfig
	sh /lab/check-net-config.sh "$out/.config"
	if [ -n "$GUARD" ]; then
		grep -qx CONFIG_MTD_UBI_OPENDOT_GUARD=y "$out/.config" || { echo "the write guard is off"; exit 1; }
	elif grep -q "^CONFIG_MTD_UBI_OPENDOT_GUARD=" "$out/.config"; then
		echo "the plain kernel has the write guard"
		exit 1
	fi
	if [ -n "$GUARD" ] && [ -n "$USERDATA" ]; then
		grep -qx CONFIG_MTD_UBI_OPENDOT_GUARD_USERDATA=y "$out/.config" || { echo "writes to userdata are off"; exit 1; }
	elif grep -q "^CONFIG_MTD_UBI_OPENDOT_GUARD_USERDATA=" "$out/.config"; then
		echo "writes to userdata are on"
		exit 1
	fi
	make -C "$tree" O="$out" -j"$JOBS" Image
'
[ -z "$guard" ] || sha256sum "$guard"
sha256sum "$here/synthnand-layout.patch" "$work/kernel/out/.config" "$work/kernel/out/arch/arm64/boot/Image"
