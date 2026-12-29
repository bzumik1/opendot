#!/bin/sh
set -eu
. "$(dirname "$0")/net-out.sh"
tree=${LAB_KERNEL_TREE:-$base/kernel/tree}
image=${LAB_KERNEL_IMAGE:-sha256:9eaaac8a5335bf784369ac11e5737a00240462e10c50393c3d41dcdb110cc9df}
[ -f "$tree/Makefile" ] || { echo "no kernel source at $tree: set LAB_KERNEL_TREE" >&2; exit 1; }
[ ! -e "$work/kernel/out/arch/arm64/boot/Image" ] || { echo "$work/kernel already holds an Image; it is not overwritten" >&2; exit 1; }
mkdir -p "$work/kernel/out"
jobs=${LAB_KERNEL_JOBS:-1}
user=$(id -u):$(id -g)
if docker info --format '{{json .SecurityOptions}}' | grep -q rootless; then user=0:0; fi
docker run --rm --name "${LAB_NAME:-ubilab-net-kernel}" --pull=never --network=none --cpus "$jobs" --memory 1500m \
	--cap-drop ALL --security-opt no-new-privileges --user "$user" \
	-v "$tree:/tree:ro" -v "$work/kernel:/w" -v "$repo/bootctl-ubi/lab:/lab:ro" \
	-e CONFIG_ONLY="${LAB_NET_CONFIG_ONLY:-}" -e JOBS="$jobs" --entrypoint nice "$image" -n 19 sh -euc '
	tree=/tree out=/w/out
	export ARCH=arm64 CROSS_COMPILE=aarch64-linux-gnu- KBUILD_BUILD_TIMESTAMP=@0 KBUILD_BUILD_USER=lab KBUILD_BUILD_HOST=lab KBUILD_BUILD_VERSION=1
	make -s -C "$tree" O="$out" allnoconfig
	grep -v "^CONFIG_LOCALVERSION=" /lab/kernel.config >> "$out/.config"
	cat /lab/kernel-net.config >> "$out/.config"
	make -s -C "$tree" O="$out" olddefconfig
	sh /lab/check-net-config.sh "$out/.config"
	[ -z "$CONFIG_ONLY" ] || exit 0
	cmp -s /lab/synthnand.c "$tree/drivers/mtd/synthnand.c" || { echo "the source has no current synthnand.c"; exit 1; }
	grep -q synthnand "$tree/drivers/mtd/Makefile" || { echo "the source does not build synthnand"; exit 1; }
	make -C "$tree" O="$out" -j"$JOBS" Image
'
[ -n "${LAB_NET_CONFIG_ONLY:-}" ] || sha256sum "$work/kernel/out/.config" "$work/kernel/out/arch/arm64/boot/Image"
