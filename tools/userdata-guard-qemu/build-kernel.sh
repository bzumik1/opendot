#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
set -eu
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
work=${USERDATA_OUT:-$repo/out/userdata-guard}
lock=${GUARD_LOCK:-$work/build.lock}
image=${LAB_KERNEL_IMAGE:-sha256:9eaaac8a5335bf784369ac11e5737a00240462e10c50393c3d41dcdb110cc9df}
jobs=${GUARD_JOBS:-6}
mkdir -p "$work"
GUARD_OUT=$work "$repo/tools/ubi-guard-qemu/build-kernel.sh" userdata unguarded
dir=$work/kernel-system
base=$work/kernel-userdata
stage1=$repo/tools/stage1-qemu/kernel.fragment
stamp=$(cat "$base/stamp" "$stage1" "$here/build-kernel.sh" | sha256sum | cut -d" " -f1)
if [ "$(cat "$dir/stamp" 2> /dev/null)" != "$stamp" ]; then
	rm -rf "$dir"
	mkdir -p "$dir/out"
fi
sed -e 's/^# //' -e 's/ is not set$//' -e 's/=.*//' "$stage1" > "$dir/stage1.keys"
while IFS= read -r line; do
	k=$(printf '%s\n' "$line" | sed -e 's/^# //' -e 's/ is not set$//' -e 's/=.*//')
	grep -qxF "$k" "$dir/stage1.keys" || printf '%s\n' "$line"
done < "$base/fragment.config" > "$dir/fragment.config"
cat "$stage1" >> "$dir/fragment.config"
flock "$lock" docker run --rm --pull=never --network none \
	--cpus "$jobs" --memory 3g --cap-drop ALL --security-opt no-new-privileges --user 0 \
	-v "$dir:/w" -v "$base/tree:/tree:ro" --entrypoint nice "$image" -n 19 sh -euc '
	export ARCH=arm64 CROSS_COMPILE=aarch64-linux-gnu- KBUILD_BUILD_TIMESTAMP=@0 KBUILD_BUILD_USER=lab KBUILD_BUILD_HOST=lab KBUILD_BUILD_VERSION=1
	make -s -C /tree O=/w/out allnoconfig
	cat /w/fragment.config >> /w/out/.config
	make -s -C /tree O=/w/out olddefconfig
	while IFS= read -r line; do
		grep -qxF "$line" /w/out/.config || { echo "missing $line"; exit 1; }
	done < /w/fragment.config
	make -C /tree O=/w/out -j'"$jobs"' Image
' > "$dir/build.log" 2>&1 || { tail -n 40 "$dir/build.log"; exit 1; }
echo "$stamp" > "$dir/stamp"
sha256sum "$dir/out/arch/arm64/boot/Image" "$dir/out/.config"
