#!/bin/sh
set -eu
repo=$(cd "$(dirname "$0")/../.." && pwd)
work=$repo/out/ubi-lab
board=$repo/bootloader/u-boot/src/board/opendot/cannoli
export CARGO_NET_OFFLINE=true CARGO_BUILD_JOBS=1 CARGO_TARGET_DIR="$work/target"
rm -rf "$work/root"
mkdir -p "$work/root/dev" "$work/root/proc" "$work/root/sys" "$work/root/tmp"
cd "$repo/bootctl-ubi"
nice -n 19 cargo test --locked --target aarch64-unknown-linux-musl --test guest --no-run --message-format=json > "$work/build.json"
guest=$(jq -r 'select(.target.name? == "guest" and .executable != null) | .executable' "$work/build.json" | tail -n 1)
aarch64-linux-gnu-strip -o "$work/root/init" "$guest"
aarch64-linux-gnu-gcc -static -std=c11 -O2 -Wall -Wextra -Werror -I "$board" \
	"$repo/bootctl/tests/oracle/driver.c" "$board/opendot_ab.c" -o "$work/root/oracle"
aarch64-linux-gnu-strip "$work/root/oracle"
find "$work/root" -exec touch -h -d @0 {} +
sha256sum "$work/root/init" "$work/root/oracle"
