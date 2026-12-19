#!/bin/sh
set -eu
repo=$(cd "$(dirname "$0")/../.." && pwd)
work=$repo/out/ubi-lab
root=$work/root-pair
board=$repo/bootloader/u-boot/src/board/opendot/cannoli
export CARGO_NET_OFFLINE=true CARGO_BUILD_JOBS=1 CARGO_TARGET_DIR="$work/target-pair"
[ -s "$work/pairs/approved" ] && [ -s "$work/transfer/ORIGIN" ]
rm -rf "$root"
mkdir -p "$root/dev" "$root/proc" "$root/sys" "$root/tmp" "$root/inputs"
cd "$repo/bootctl-ubi/pair"
nice -n 19 cargo test --locked --target aarch64-unknown-linux-musl --test guest --no-run --message-format=json > "$work/build-pair.json"
guest=$(jq -r 'select(.target.name? == "guest" and .executable != null) | .executable' "$work/build-pair.json" | tail -n 1)
aarch64-linux-gnu-strip -o "$root/init" "$guest"
aarch64-linux-gnu-gcc -static -std=c11 -O2 -Wall -Wextra -Werror -I "$board" \
	"$repo/bootctl/tests/oracle/driver.c" "$board/opendot_ab.c" -o "$root/oracle"
aarch64-linux-gnu-strip "$root/oracle"
CC=aarch64-linux-gnu-gcc "$repo/tools/build-ota-sim-supervisor.sh" "$root/supervisor" -static
aarch64-linux-gnu-strip "$root/supervisor"
cp -r "$work/pairs/approved" "$work/pairs/builds" "$root/inputs/"
find "$root" -exec touch -h -d @0 {} +
sha256sum "$root/init" "$root/oracle" "$root/supervisor"
