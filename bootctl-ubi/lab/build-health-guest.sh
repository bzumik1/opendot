#!/bin/sh
set -eu
. "$(dirname "$0")/net-out.sh"
if [ "$#" -eq 3 ] && [ "$1" = --static-busybox ]; then
    shift
    busybox=$(realpath "$1")
    target=
elif [ "$#" -eq 2 ]; then
    target=$(realpath "$1")
    busybox=$target/bin/busybox
else
    echo "usage: $0 BUILDROOT_TARGET AGENT | --static-busybox BUSYBOX AGENT" >&2
    exit 2
fi
agent=$(realpath "$2")
root=$work/root-health
mkdir -p "$work"
mkdir "$root"
mkdir -p "$root/bin" "$root/dev" "$root/etc/opendot" "$root/etc/init.d" "$root/lib" \
    "$root/proc" "$root/run" "$root/sbin" "$root/sys" "$root/tmp" "$root/usr/bin" "$root/usr/sbin"
install -m 755 "$busybox" "$root/bin/busybox"
for cmd in awk base64 cat chmod cp cut dd grep head ln ls mkdir mount mv rm seq sh sleep tail touch tr; do
    ln -s busybox "$root/bin/$cmd"
done
ln -s ../bin/busybox "$root/sbin/poweroff"
if [ -n "$target" ]; then
    install -m 755 "$target/lib/libc.so" "$target/lib/libgcc_s.so.1" "$root/lib/"
    ln -s libc.so "$root/lib/ld-musl-aarch64.so.1"
fi
overlay=$repo/buildroot/board/cannoli/rootfs-overlay
install -m 755 "$overlay/etc/init.d/S99opendot-boot" "$root/etc/init.d/"
install -m 755 "$overlay/usr/sbin/opendot-agent-supervise" "$root/usr/sbin/"
install -m 755 "$agent" "$root/usr/bin/opendot-agent"
install -m 755 "$repo/tools/agent-health-guest.sh" "$root/init"
root=$(realpath "$root")
cd "$repo"
cargo build --frozen --release --target aarch64-unknown-linux-musl -p opendot-ota-controller
install -m 755 "${CARGO_TARGET_DIR:-$repo/target}/aarch64-unknown-linux-musl/release/opendot-ota-controller" "$root/controller"
export CARGO_TARGET_DIR="$root/../target-health"
cargo build --frozen --manifest-path bootctl-ubi/Cargo.toml --release --target aarch64-unknown-linux-musl --features trial-reach --bin opendot-boot-reach
install -m 755 "$CARGO_TARGET_DIR/aarch64-unknown-linux-musl/release/opendot-boot-reach" "$root/reach"
cargo build --frozen --manifest-path bootctl-ubi/Cargo.toml --release --target aarch64-unknown-linux-musl --features cannoli-read-only --bin opendot-boot-observe
install -m 755 "$CARGO_TARGET_DIR/aarch64-unknown-linux-musl/release/opendot-boot-observe" "$root/observe-cannoli"
cargo build --frozen --manifest-path bootctl-ubi/Cargo.toml --release --target aarch64-unknown-linux-musl --bin opendot-boot-observe
install -m 755 "$CARGO_TARGET_DIR/aarch64-unknown-linux-musl/release/opendot-boot-observe" "$root/observe"
cargo test --frozen --manifest-path bootctl-ubi/Cargo.toml --release --no-run \
    --target aarch64-unknown-linux-musl --test health --message-format=json-render-diagnostics >"$root/../health.json"
testbin=$(jq -ser '[.[] | select(.target.name? == "health") | .executable | strings] | if length == 1 then .[0] else error("expected one health test") end' "$root/../health.json")
install -m 755 "$testbin" "$root/test-device"
board=bootloader/u-boot/src/board/opendot/cannoli
aarch64-linux-gnu-gcc -static -std=c11 -O2 -Wall -Wextra -Werror -I "$board" \
    bootctl/tests/oracle/driver.c "$board/opendot_ab.c" -o "$root/oracle"
CC=aarch64-linux-gnu-gcc sh tools/build-ota-sim-supervisor.sh "$root/supervisor" -static
sha256sum "$root/reach" "$root/observe" "$root/observe-cannoli" "$root/controller" "$root/init" "$root/test-device" "$root/supervisor" "$root/oracle" "$root/usr/bin/opendot-agent"
