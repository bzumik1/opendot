#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
set -eu

[ $# -eq 3 ] || {
	echo "usage: $0 linux-6.12.120.tar.xz WORK_DIR JOBS" >&2
	exit 2
}
tarball=$1
work=$2
jobs=$3
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../../.." && pwd)
lab=$repo/bootctl-ubi/lab

want=$(awk '$3 == "linux-6.12.120.tar.xz" { print $2 }' "$repo/buildroot/patches/linux/linux.hash")
echo "$want  $tarball" | sha256sum -c - > /dev/null
mkdir -p "$work/out"
work=$(cd "$work" && pwd)
if [ ! -d "$work/tree" ]; then
	rm -rf "$work/tree.new"
	mkdir "$work/tree.new"
	python3 -c 'import lzma, shutil, sys; shutil.copyfileobj(lzma.open(sys.argv[1]), sys.stdout.buffer)' "$tarball" |
		tar -C "$work/tree.new" --strip-components 1 -xf -
	[ -f "$work/tree.new/Makefile" ]
	mv "$work/tree.new" "$work/tree"
fi
cmp -s "$lab/synthnand.c" "$work/tree/drivers/mtd/synthnand.c" || cp "$lab/synthnand.c" "$work/tree/drivers/mtd/synthnand.c"
grep -q synthnand "$work/tree/drivers/mtd/Makefile" || echo 'obj-y += synthnand.o' >> "$work/tree/drivers/mtd/Makefile"

export ARCH=arm64 CROSS_COMPILE=aarch64-linux-gnu- KBUILD_BUILD_TIMESTAMP=@0 KBUILD_BUILD_USER=lab KBUILD_BUILD_HOST=lab KBUILD_BUILD_VERSION=1
make -s -C "$work/tree" O="$work/out" allnoconfig
cat "$lab/kernel.config" "$here/kernel.config" >> "$work/out/.config"
make -s -C "$work/tree" O="$work/out" olddefconfig
cat "$lab/kernel.config" "$here/kernel.config" | while IFS= read -r line; do
	grep -qxF "$line" "$work/out/.config" || {
		echo "missing $line" >&2
		exit 1
	}
done
make -s -C "$work/tree" O="$work/out" -j"$jobs" Image
