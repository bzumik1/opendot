#!/bin/sh
set -eu
. "$(dirname "$0")/net-out.sh"
root=$work/root-pair
board=$repo/bootloader/u-boot/src/board/opendot/cannoli
export CARGO_NET_OFFLINE=true CARGO_BUILD_JOBS=1 CARGO_TARGET_DIR="$work/target-pair"
[ -s "$base/pairs/approved" ] && [ -s "$base/transfer/ORIGIN" ]
mkdir -p "$work"
rm -rf "$root"
mkdir -p "$root/dev" "$root/proc" "$root/sys" "$root/tmp" "$root/inputs"
cd "$repo/bootctl-ubi/pair"
nice -n 19 cargo test --locked --target aarch64-unknown-linux-musl --test guest --no-run --message-format=json > "$work/build-pair.json"
guest=$(jq -r 'select(.target.name? == "guest" and .executable != null) | .executable' "$work/build-pair.json" | tail -n 1)
aarch64-linux-gnu-strip -o "$root/init" "$guest"
cargo build --manifest-path ../Cargo.toml --locked --target aarch64-unknown-linux-musl --features lab-install --bin opendot-ubi-install
mkdir -p "$root/usr/bin"
aarch64-linux-gnu-strip -o "$root/usr/bin/opendot-ubi-install" "$CARGO_TARGET_DIR/aarch64-unknown-linux-musl/debug/opendot-ubi-install"
aarch64-linux-gnu-gcc -static -std=c11 -O2 -Wall -Wextra -Werror -I "$board" \
	"$repo/bootctl/tests/oracle/driver.c" "$board/opendot_ab.c" -o "$root/oracle"
aarch64-linux-gnu-strip "$root/oracle"
CC=aarch64-linux-gnu-gcc "$repo/tools/build-ota-sim-supervisor.sh" "$root/supervisor" -static
aarch64-linux-gnu-strip "$root/supervisor"
cp -r "$base/pairs/approved" "$base/pairs/builds" "$root/inputs/"
find "$root" -exec touch -h -d @0 {} +
sha256sum "$root/init" "$root/usr/bin/opendot-ubi-install" "$root/oracle" "$root/supervisor"
