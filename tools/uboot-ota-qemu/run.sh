#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
set -eu
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
work=${UBOOT_LAB_OUT:-$repo/out/uboot-ota}
kernels=${GUARD_OUT:-$repo/out/ubi-guard}
target=${UBOOT_LAB_TARGET:-$work/guest-target}
mkdir -p "$work"
work=$(cd "$work" && pwd)
export UBOOT_LAB_OUT="$work" GUARD_OUT="$kernels" CARGO_TARGET_DIR="$target"

manifest=$here/guest/Cargo.toml
cargo build --locked --release --manifest-path "$manifest"
host=$target/release/uboot-ota-lab
guest=$target/aarch64-unknown-linux-musl/release/uboot-ota-lab

rm -rf "$work/images"
"$host" "$work/images"
python3 -IB "$here/test_bl2.py" "$host" "$work/images"
[ "${1:-}" != --host-only ] || exit 0
cargo build --locked --release --manifest-path "$manifest" --target aarch64-unknown-linux-musl

"$here/../ubi-guard-qemu/build-kernel.sh" uboot
exec python3 -IB "$here/lab.py" --kernel "$kernels/kernel-uboot/out/arch/arm64/boot/Image" \
	--guest "$guest" --images "$work/images" "$@"
