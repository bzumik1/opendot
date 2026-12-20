#!/usr/bin/env bash
set -euo pipefail

if [[ $# -ne 1 || ! -f "$1" ]]; then
    printf 'Usage: %s <local BlueZ 5.79 archive>\n' "$0" >&2
    exit 2
fi

repo_dir=$(cd -- "$(dirname -- "$0")/../.." && pwd)
output_dir="$repo_dir/target/aloop-ci/btvirt-tools"
build_dir=$(mktemp -d)
trap 'rm -rf -- "$build_dir"' EXIT

cp -- "$1" "$build_dir/bluez-5.79.tar.xz"
cd "$build_dir"
sha256sum -c <<'HASH'
4164a5303a9f71c70f48c03ff60be34231b568d93a9ad5e79928d34e6aa0ea8a  bluez-5.79.tar.xz
HASH

tar -xJf bluez-5.79.tar.xz
cd bluez-5.79
sha256sum -c <<'HASH'
b499eddebda05a8859e32b820a64577d91f1de2b52efa2a1575a2cb4000bc259  COPYING
ec60b993835e2c6b79e6d9226345f4e614e686eb57dc13b6420c15a33a8996e5  COPYING.LIB
HASH

sed 's|^#include "src/eir.h"$|#include "lib/uuid.h"|' src/shared/ad.c > "$build_dir/ad.c"
mv -- "$build_dir/ad.c" src/shared/ad.c

"${CROSS_COMPILE:-aarch64-linux-gnu-}gcc" -O2 -static -s -I. -DVERSION='"5.79"' \
    -DHAVE_LINUX_IF_ALG_H -DHAVE_LINUX_TYPES_H -DHAVE_SYS_RANDOM_H -DHAVE_GETRANDOM \
    emulator/{main,serial,server,vhci,btdev,bthost,smp,phy,amp,le}.c \
    src/shared/{mainloop,mainloop-notify,io-mainloop,timeout-mainloop,crypto,util,queue,ecc,ad}.c \
    lib/{bluetooth,uuid}.c -o "$build_dir/btvirt"

mkdir -p -- "$output_dir"
cp -- "$build_dir/btvirt" COPYING COPYING.LIB "$output_dir/"
