#!/bin/sh
set -eu
HERE=$(cd "$(dirname "$0")" && pwd -P)
. "$HERE/lib.sh"
lower_priority "$@"

usage() {
	cat >&2 <<USAGE
usage: build-kernel.sh --tree LINUX_SOURCE --build-image IMAGE --out NEW_DIR (--guard-patch FILE [--guard-userdata] | --no-guard) [--max-mb N]
USAGE
	exit 2
}

tree= image= out= max_mb=900 guard_patch= no_guard= userdata=0
while [ $# -gt 0 ]; do
	case $1 in
	--no-guard) no_guard=1; shift; continue ;;
	--guard-userdata) userdata=1; shift; continue ;;
	esac
	[ $# -ge 2 ] || usage
	case $1 in
	--tree) tree=${2:-}; shift 2 ;;
	--build-image) image=${2:-}; shift 2 ;;
	--out) out=${2:-}; shift 2 ;;
	--max-mb) max_mb=${2:-}; shift 2 ;;
	--guard-patch) guard_patch=${2:-}; shift 2 ;;
	*) usage ;;
	esac
done
require_option --tree "$tree"
require_option --build-image "$image"
require_option --out "$out"
require_positive_int --max-mb "$max_mb"
if [ -n "$no_guard" ] && [ -n "$guard_patch" ]; then
	die "--guard-patch and --no-guard exclude each other"
fi
if [ -z "$no_guard" ] && [ -z "$guard_patch" ]; then
	die "missing option --guard-patch FILE or --no-guard"
fi
if [ -n "$no_guard" ] && [ "$userdata" = 1 ]; then
	die "--guard-userdata needs --guard-patch FILE"
fi

tree=$(abs_dir "$tree")
require_bind_safe "the harness directory" "$HERE"
require_bind_safe --tree "$tree"
if [ -n "$guard_patch" ]; then
	guard_patch=$(abs_file "$guard_patch")
	require_bind_safe --guard-patch "$guard_patch"
fi
version=$(awk '/^(VERSION|PATCHLEVEL|SUBLEVEL) =/ { v = v (v ? "." : "") $3 } END { print v }' "$tree/Makefile")
[ "$version" = "$KERNEL_VERSION" ] || die "the source tree is Linux $version, expected $KERNEL_VERSION"
[ ! -e "$tree/.config" ] || die "the source tree has a .config, it must be pristine"
out=$(new_dir_path "$out") || exit 1
require_rootless_docker
require_image "$image"
make_private_dir "$out"
require_free_space "$out" "$max_mb"

if [ -n "$guard_patch" ]; then
	variant=guarded
	mounts="-v $tree:/pristine:ro -v /linux -v $guard_patch:/guard.patch:ro"
else
	variant=unguarded
	mounts="-v $tree:/linux:ro"
fi

echo "building Linux $version ($variant) for arm64, log in $out/build.log"
docker run $SANDBOX --cpus=4 --memory=4g --tmpfs /tmp:rw,exec,size=1500m --env=VARIANT=$variant --env=USERDATA=$userdata \
	$mounts -v "$HERE/kernel.fragment:/kernel.fragment:ro" -v "$out:/out" \
	--entrypoint nice "$image" -n 19 sh -euc '
	if [ "$VARIANT" = guarded ]; then
		cp -a /pristine/. /linux/
		patch -p1 -F0 --no-backup-if-mismatch -d /linux < /guard.patch
		[ -z "$(find /linux -name "*.orig" -o -name "*.rej")" ]
		patch_sha256=$(sha256sum < /guard.patch | cut -d" " -f1)
	else
		patch_sha256=none
	fi
	export ARCH=arm64 CROSS_COMPILE=aarch64-linux-gnu- KBUILD_BUILD_TIMESTAMP=@0 KBUILD_BUILD_USER=lab KBUILD_BUILD_HOST=lab KBUILD_BUILD_VERSION=1
	obj=/tmp/obj
	mkdir "$obj"
	make -s -C /linux O="$obj" allnoconfig
	cat /kernel.fragment >> "$obj/.config"
	[ "$VARIANT" != guarded ] || echo CONFIG_MTD_UBI_OPENDOT_GUARD=y >> "$obj/.config"
	[ "$USERDATA" = 0 ] || echo CONFIG_MTD_UBI_OPENDOT_GUARD_USERDATA=y >> "$obj/.config"
	make -s -C /linux O="$obj" olddefconfig
	missing=0
	while IFS= read -r line; do
		grep -qxF "$line" "$obj/.config" || { echo "MISSING $line"; missing=1; }
	done < /kernel.fragment
	if [ "$VARIANT" = guarded ]; then
		grep -qxF CONFIG_MTD_UBI_OPENDOT_GUARD=y "$obj/.config" || { echo "MISSING CONFIG_MTD_UBI_OPENDOT_GUARD=y"; missing=1; }
		[ "$(grep -cxF CONFIG_MTD_UBI_OPENDOT_GUARD_USERDATA=y "$obj/.config")" = "$USERDATA" ] || { echo "WRONG CONFIG_MTD_UBI_OPENDOT_GUARD_USERDATA"; missing=1; }
	else
		! grep -q OPENDOT_GUARD "$obj/.config" || { echo "UNEXPECTED OPENDOT_GUARD in the config"; missing=1; }
	fi
	[ "$missing" = 0 ]
	make -C /linux O="$obj" -j4 Image
	cp "$obj/arch/arm64/boot/Image" /out/Image
	cp "$obj/.config" /out/config
	grep -qaF "Linux version 6.12.120-stage1lab" /out/Image
	{
		aarch64-linux-gnu-gcc --version | head -n 1
		echo "variant $VARIANT"
		echo "guard userdata $USERDATA"
		echo "guard patch sha256 $patch_sha256"
	} > /out/toolchain.txt
	cd /out
	sha256sum Image > Image.sha256
' > "$out/build.log" 2>&1 || { tail -n 20 "$out/build.log" >&2; die "kernel build failed"; }
check_cap "$out" "$max_mb"
echo "image id $(image_id "$image")" >> "$out/toolchain.txt"
cat "$out/Image.sha256"
