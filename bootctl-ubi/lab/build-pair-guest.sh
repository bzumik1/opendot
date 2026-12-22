#!/bin/sh
set -eu
. "$(dirname "$0")/net-out.sh"
case "$#:${1-}" in
0:) root=$work/root-pair; test -s "$base/pairs/approved" ;;
1:--ssh-install) root=$work/root-ssh-install ;;
*) echo "usage: $0 [--ssh-install]" >&2; exit 2 ;;
esac
board=$repo/bootloader/u-boot/src/board/opendot/cannoli
export CARGO_NET_OFFLINE=true CARGO_BUILD_JOBS=1 CARGO_TARGET_DIR="$work/target-pair"
[ -s "$base/transfer/ORIGIN" ]
mkdir -p "$work"
rm -rf "$root"
mkdir -p "$root/dev" "$root/proc" "$root/sys" "$root/tmp" "$root/inputs"
cd "$repo/bootctl-ubi/pair"
nice -n 19 cargo test --locked --target aarch64-unknown-linux-musl --test guest --no-run --message-format=json > "$work/build-pair.json"
guest=$(jq -r 'select(.target.name? == "guest" and .executable != null) | .executable' "$work/build-pair.json" | tail -n 1)
aarch64-linux-gnu-strip -o "$root/init" "$guest"
cargo build --manifest-path ../Cargo.toml --locked --target aarch64-unknown-linux-musl --features lab-install,volume-update-writer --bin opendot-ubi-install
mkdir -p "$root/usr/bin"
aarch64-linux-gnu-strip -o "$root/usr/bin/opendot-ubi-install" "$CARGO_TARGET_DIR/aarch64-unknown-linux-musl/debug/opendot-ubi-install"
aarch64-linux-gnu-gcc -static -std=c11 -O2 -Wall -Wextra -Werror -I "$board" \
	"$repo/bootctl/tests/oracle/driver.c" "$board/opendot_ab.c" -o "$root/oracle"
aarch64-linux-gnu-strip "$root/oracle"
CC=aarch64-linux-gnu-gcc "$repo/tools/build-ota-sim-supervisor.sh" "$root/supervisor" -static
aarch64-linux-gnu-strip "$root/supervisor"
if [ "$#" = 0 ]; then
    cp -r "$base/pairs/approved" "$base/pairs/builds" "$root/inputs/"
else
    source_root=${LAB_DROPBEAR_ROOT:-$work/root-dropbear}
    mkdir -p "$root/inputs/builds" "$root/bin" "$root/etc" "$root/usr/sbin" "$root/lib" "$root/run"
    install -d -m 0700 "$root/root" "$root/root/.ssh" "$root/etc/dropbear"
    for file in bin/busybox bin/sh usr/sbin/dropbear usr/bin/dropbearkey etc/passwd etc/shells lib/libc.so lib/ld-musl-aarch64.so.1; do
        cp -a "$source_root/$file" "$root/$file"
    done
    printf "%s\n" "127.0.0.1 localhost" > "$root/etc/hosts"
    test -x "$root/bin/sh"
    test -x "$root/usr/bin/dropbearkey"
fi
find "$root" -exec touch -h -d @0 {} +
sha256sum "$root/init" "$root/usr/bin/opendot-ubi-install" "$root/oracle" "$root/supervisor"
