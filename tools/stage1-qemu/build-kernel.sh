#!/bin/sh
set -eu
HERE=$(cd "$(dirname "$0")" && pwd -P)
. "$HERE/lib.sh"
lower_priority "$@"

usage() {
	cat >&2 <<USAGE
usage: build-kernel.sh --tree LINUX_SOURCE --build-image IMAGE --out NEW_DIR [--max-mb N]
USAGE
	exit 2
}

tree= image= out= max_mb=900
while [ $# -gt 0 ]; do
	case $1 in
	--tree) tree=${2:-}; shift 2 ;;
	--build-image) image=${2:-}; shift 2 ;;
	--out) out=${2:-}; shift 2 ;;
	--max-mb) max_mb=${2:-}; shift 2 ;;
	*) usage ;;
	esac
done
require_option --tree "$tree"
require_option --build-image "$image"
require_option --out "$out"
require_positive_int --max-mb "$max_mb"

tree=$(abs_dir "$tree")
require_bind_safe "the harness directory" "$HERE"
require_bind_safe --tree "$tree"
version=$(awk '/^(VERSION|PATCHLEVEL|SUBLEVEL) =/ { v = v (v ? "." : "") $3 } END { print v }' "$tree/Makefile")
[ "$version" = "$KERNEL_VERSION" ] || die "the source tree is Linux $version, expected $KERNEL_VERSION"
[ ! -e "$tree/.config" ] || die "the source tree has a .config, it must be pristine"
out=$(new_dir_path "$out") || exit 1
require_rootless_docker
require_image "$image"
make_private_dir "$out"
require_free_space "$out" "$max_mb"

echo "building Linux $version for arm64, log in $out/build.log"
docker run $SANDBOX --cpus=4 --memory=4g --tmpfs /tmp:rw,exec,size=1500m \
	-v "$tree:/linux:ro" -v "$HERE/kernel.fragment:/kernel.fragment:ro" -v "$out:/out" \
	--entrypoint nice "$image" -n 19 sh -euc '
	export ARCH=arm64 CROSS_COMPILE=aarch64-linux-gnu- KBUILD_BUILD_TIMESTAMP=@0 KBUILD_BUILD_USER=lab KBUILD_BUILD_HOST=lab KBUILD_BUILD_VERSION=1
	obj=/tmp/obj
	mkdir "$obj"
	make -s -C /linux O="$obj" allnoconfig
	cat /kernel.fragment >> "$obj/.config"
	make -s -C /linux O="$obj" olddefconfig
	missing=0
	while IFS= read -r line; do
		grep -qxF "$line" "$obj/.config" || { echo "MISSING $line"; missing=1; }
	done < /kernel.fragment
	[ "$missing" = 0 ]
	make -C /linux O="$obj" -j4 Image
	cp "$obj/arch/arm64/boot/Image" /out/Image
	cp "$obj/.config" /out/config
	aarch64-linux-gnu-gcc --version | head -n 1 > /out/toolchain.txt
	cd /out
	sha256sum Image > Image.sha256
' > "$out/build.log" 2>&1 || { tail -n 20 "$out/build.log" >&2; die "kernel build failed"; }
check_cap "$out" "$max_mb"
echo "image id $(image_id "$image")" >> "$out/toolchain.txt"
cat "$out/Image.sha256"
