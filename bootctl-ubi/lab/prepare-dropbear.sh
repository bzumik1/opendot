#!/bin/sh
set -eu
. "$(dirname "$0")/net-out.sh"
[ "$#" -eq 2 ] || { echo "usage: $0 BUILDROOT_BUILD_DIR OBSERVER_SQUASHFS" >&2; exit 2; }
build=$(realpath "$1")
image=$(realpath "$2")
root=$work/root-dropbear
[ -x "$work/root-health/test-device" ] && [ ! -e "$root" ] || exit 1
scratch=$(mktemp -d "$work/.dropbear.XXXXXXXX")
trap 'rm -rf "$scratch"' EXIT
cross=$build/host/bin/aarch64-linux-
cp -R "$build"/build/dropbear-* "$scratch/client"
[ "$(grep -c DO_HOST_LOOKUP "$scratch/client/localoptions.h")" = 0 ]
make -C "$scratch/client" -j2 OBJ_DIR=./labobj PROGRAMS=dbclient MULTI=0 \
    CC="${cross}gcc" AR="${cross}gcc-ar" RANLIB="${cross}gcc-ranlib" dbclient >"$scratch/client.log" 2>&1 || {
    tail -30 "$scratch/client.log" >&2
    exit 1
}
"${cross}strip" "$scratch/client/dbclient"
"$build/host/bin/unsquashfs" -no-progress -d "$scratch/image" "$image" \
    usr/sbin/dropbear usr/bin/dropbearkey usr/bin/opendot-boot-observe \
    lib/libc.so lib/ld-musl-aarch64.so.1 etc/shells etc/passwd etc/default/dropbear
for name in usr/sbin/dropbear usr/bin/opendot-boot-observe lib/libc.so etc/passwd etc/shells; do
    file="$scratch/image/$name"
    [ -s "$file" ] && [ -f "$file" ] && [ ! -L "$file" ] || { echo "missing image file: $name" >&2; exit 1; }
done
grep -Fxq 'DROPBEAR_ARGS="-s -W 262144"' "$scratch/image/etc/default/dropbear"
sh "$(dirname "$0")/../../buildroot/board/cannoli/check-dropbear.sh" "$scratch/image/usr/sbin/dropbear"
[ "$(readlink "$scratch/image/usr/bin/dropbearkey")" = ../sbin/dropbear ]
[ "$(readlink "$scratch/image/lib/ld-musl-aarch64.so.1")" = libc.so ]
cp -a "$work/root-health" "$scratch/guest"
guest=$scratch/guest
install -d -m 0700 "$guest/root" "$guest/root/.ssh" "$guest/etc/dropbear"
cp -a "$scratch/image/." "$guest/"
install -m 0755 "$scratch/client/dbclient" "$guest/usr/bin/dbclient"
install -m 0755 "$guest/usr/bin/opendot-boot-observe" "$guest/observe-cannoli"
(cd "$guest" && sha256sum usr/sbin/dropbear usr/bin/dbclient usr/bin/opendot-boot-observe lib/libc.so)
mv "$guest" "$root"
