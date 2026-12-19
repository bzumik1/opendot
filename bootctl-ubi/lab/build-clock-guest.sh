#!/bin/sh
set -eu
. "$(dirname "$0")/net-out.sh"
sh "$repo/bootctl-ubi/lab/build-pair-guest.sh"
cd "$repo"
export CARGO_TARGET_DIR="$work/target-clock"
nice -n 19 cargo rustc --frozen --target aarch64-unknown-linux-musl --profile test \
    -p opendot-agent --bin opendot-agent --features announce-https \
    --message-format=json-render-diagnostics -- --cfg opendot_maintenance > "$work/clock.json"
binary=$(jq -ser '[.[] | select(.target.name? == "opendot-agent" and .profile.test == true) | .executable | strings] | if length == 1 then .[0] else error("expected one agent test executable") end' "$work/clock.json")
aarch64-linux-gnu-strip -o "$work/root-pair/clock" "$binary"
touch -d @0 "$work/root-pair/clock" "$work/root-pair"
sha256sum "$work/root-pair/clock"
