#!/bin/sh
set -eu
lab=$(cd "$(dirname "$0")/.." && pwd)
repo=$(cd "$lab/../.." && pwd)
work=${LAB_CANNOLI_OUT:-$repo/out/ubi-lab-cannoli}
export LAB_NET_OUT="$work"
archive=${1:?usage: build-kernel.sh linux-6.12.120.tar.xz [GUARD_PATCH]}
guard=${2:-$repo/buildroot/patches/linux/0018-mtd-ubi-opendot-slot-write-guard.patch}
image=${LAB_KERNEL_IMAGE:-sha256:9eaaac8a5335bf784369ac11e5737a00240462e10c50393c3d41dcdb110cc9df}
jobs=${LAB_KERNEL_JOBS:-6}
uboot_patch=$repo/buildroot/patches/linux/0019-mtd-ubi-opendot-uboot-slot-update.patch
options=
for option in ${LAB_GUARD_OPTIONS:-}; do
	case $option in
	userdata) options="$options MTD_UBI_OPENDOT_GUARD_USERDATA" ;;
	uboot) options="$options MTD_UBI_OPENDOT_GUARD_UBOOT" ;;
	*)
		echo "unknown guard option $option" >&2
		exit 2
		;;
	esac
done
[ -s "$guard" ] || { echo "no write guard patch $guard" >&2; exit 1; }
[ ! -e "$work/linux" ] || { echo "$work/linux already exists; it is not overwritten" >&2; exit 1; }
sh "$lab/prepare-kernel-net.sh" "$archive"
patch -p1 -F0 --no-backup-if-mismatch -d "$work/linux" < "$guard"
case $options in
*GUARD_UBOOT*) patch -p1 -F0 --no-backup-if-mismatch -d "$work/linux" < "$uboot_patch" ;;
esac
patch -p1 -F0 --no-backup-if-mismatch -d "$work/linux" < "$lab/cannoli/synthnand.patch"
mkdir -p "$work/kernel/out"
docker run --rm --name "${LAB_NAME:-ubilab-cannoli-kernel}" --pull=never --network=none --cpus "$jobs" --memory 3g \
	--cap-drop ALL --security-opt no-new-privileges --user 0 -e JOBS="$jobs" -e OPTIONS="$options" \
	-v "$work/linux:/tree:ro" -v "$work/kernel:/w" -v "$lab:/lab:ro" --entrypoint nice "$image" -n 19 sh -euc '
	tree=/tree out=/w/out
	export ARCH=arm64 CROSS_COMPILE=aarch64-linux-gnu- KBUILD_BUILD_TIMESTAMP=@0 KBUILD_BUILD_USER=lab KBUILD_BUILD_HOST=lab KBUILD_BUILD_VERSION=1
	make -s -C "$tree" O="$out" allnoconfig
	grep -v "^CONFIG_LOCALVERSION=" /lab/kernel.config >> "$out/.config"
	cat /lab/kernel-net.config >> "$out/.config"
	echo CONFIG_MTD_UBI_OPENDOT_GUARD=y >> "$out/.config"
	for option in $OPTIONS; do
		echo "CONFIG_$option=y" >> "$out/.config"
	done
	make -s -C "$tree" O="$out" olddefconfig
	sh /lab/check-net-config.sh "$out/.config"
	grep -qx CONFIG_MTD_UBI_OPENDOT_GUARD=y "$out/.config" || { echo "the write guard is off"; exit 1; }
	for option in MTD_UBI_OPENDOT_GUARD_USERDATA MTD_UBI_OPENDOT_GUARD_UBOOT; do
		want=n got=n
		case " $OPTIONS " in *" $option "*) want=y ;; esac
		! grep -qx "CONFIG_$option=y" "$out/.config" || got=y
		[ "$got" = "$want" ] || { echo "CONFIG_$option is $got, not $want"; exit 1; }
	done
	make -C "$tree" O="$out" -j"$JOBS" Image
'
sha256sum "$guard" "$work/kernel/out/.config" "$work/kernel/out/arch/arm64/boot/Image"
