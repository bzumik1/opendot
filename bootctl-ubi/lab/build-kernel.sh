#!/bin/sh
set -eu
repo=$(cd "$(dirname "$0")/../.." && pwd)
work=$repo/out/ubi-lab
tarball=${1:?usage: build-kernel.sh linux-6.12.120.tar.xz}
image=${LAB_KERNEL_IMAGE:-sha256:9eaaac8a5335bf784369ac11e5737a00240462e10c50393c3d41dcdb110cc9df}
want=$(awk '$3 == "linux-6.12.120.tar.xz" { print $2 }' "$repo/buildroot/patches/linux/linux.hash")
echo "$want  $tarball" | sha256sum -c -
mkdir -p "$work/kernel/out"
if [ ! -d "$work/kernel/tree" ]; then
	mkdir "$work/kernel/tree.new"
	tar -C "$work/kernel/tree.new" --strip-components 1 -xf "$tarball"
	mv "$work/kernel/tree.new" "$work/kernel/tree"
fi
docker run --rm --name "${LAB_NAME:-ubilab-kernel}" --pull=never --network=none --cpus 1 --memory 1500m \
	--cap-drop ALL --security-opt no-new-privileges --user 0 \
	-v "$work/kernel:/w" -v "$repo/bootctl-ubi/lab:/lab:ro" --entrypoint nice "$image" -n 19 sh -euc '
	tree=/w/tree out=/w/out
	export ARCH=arm64 CROSS_COMPILE=aarch64-linux-gnu- KBUILD_BUILD_TIMESTAMP=@0 KBUILD_BUILD_USER=lab KBUILD_BUILD_HOST=lab KBUILD_BUILD_VERSION=1
	cmp -s /lab/synthnand.c "$tree/drivers/mtd/synthnand.c" || cp /lab/synthnand.c "$tree/drivers/mtd/synthnand.c"
	grep -q synthnand "$tree/drivers/mtd/Makefile" || echo "obj-y += synthnand.o" >> "$tree/drivers/mtd/Makefile"
	make -s -C "$tree" O="$out" allnoconfig
	cat /lab/kernel.config >> "$out/.config"
	make -s -C "$tree" O="$out" olddefconfig
	while IFS= read -r line; do
		grep -qxF "$line" "$out/.config" || { echo "missing $line"; exit 1; }
	done < /lab/kernel.config
	for off in NET PCI MODULES VIRTIO_MMIO MTD_UBI_FASTMAP; do
		! grep -q "^CONFIG_$off=" "$out/.config" || { echo "unexpected CONFIG_$off"; exit 1; }
	done
	make -C "$tree" O="$out" -j1 Image
'
sha256sum "$work/kernel/out/arch/arm64/boot/Image"
