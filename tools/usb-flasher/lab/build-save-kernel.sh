#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
set -eu

[ $# -eq 3 ] || {
	echo "usage: $0 LAB_KERNEL_WORK_DIR OUT_DIR JOBS" >&2
	exit 2
}
built=$(cd "$1" && pwd)
mkdir -p "$2"
out=$(cd "$2" && pwd)
jobs=$3
want="CONFIG_VIRTIO_MENU=y CONFIG_VIRTIO_MMIO=y CONFIG_VIRTIO_CONSOLE=y"

cp "$built/out/.config" "$out/.config"
# shellcheck disable=SC2086
printf '%s\n' $want >> "$out/.config"

export ARCH=arm64 CROSS_COMPILE=aarch64-linux-gnu- KBUILD_BUILD_TIMESTAMP=@0 KBUILD_BUILD_USER=lab KBUILD_BUILD_HOST=lab KBUILD_BUILD_VERSION=1
make -s -C "$built/tree" O="$out" olddefconfig
for line in $want; do
	grep -qxF "$line" "$out/.config" || {
		echo "missing $line" >&2
		exit 1
	}
done
make -s -C "$built/tree" O="$out" -j"$jobs" Image
