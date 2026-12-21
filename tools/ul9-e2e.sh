#!/bin/bash
set -euo pipefail
umask 077
ulimit -c 0
source_dir=$(cd "$(dirname "$0")/.." && pwd -P)
[[ $TMPDIR == /* && $(cd "$TMPDIR" && pwd -P) == "$TMPDIR" ]]
[[ $TMPDIR/ != "$source_dir/"* ]]
[[ $(findmnt -fn -o FSTYPE -T /dev/shm) == tmpfs ]]
[[ $(findmnt -fn -o FSTYPE -T "$CARGO_HOME") == overlay ]]
[[ $(cat /proc/1/comm) == tini && $(nice) == 19 ]]
[[ $(ip -o link show | wc -l) == 1 && -d /sys/class/net/lo ]]
[[ $(df -Pm "$TMPDIR" | awk 'NR==2 {print $4}') -gt 9728 ]]
S=$(mktemp -d "$TMPDIR/ul9-e2e.XXXXXXXX")
cd "$S"
test "$(pwd -P)" = "$S"
export CARGO_TARGET_DIR="$S/target" CARGO_NET_OFFLINE=true RUSTFLAGS="--cfg opendot_ul9"
mkdir source
tar -C "$source_dir" --exclude=./.git --exclude=./target -cf - . | tar -C source -xf -
cd source
test "$(pwd -P)" = "$S/source"
build() {
    cargo "$@" --locked --offline -j1 -p opendot-agent --features ul9-button
}
cc -O2 tools/ul9-e2e.c -o "$S/check" 2>"$S/cc.log"
build build --bin opendot-agent >"$S/prod.log" 2>&1
trial() (
    dir=$(mktemp -d "$S/$1.XXXXXXXX")
    cd "$dir"
    test "$(pwd -P)" = "$dir"
    install -m700 "$2" opendot-agent-ul9
    printf %s "$1" >case
    trap 'rm -f api.key diag events opendot-agent-ul9' EXIT
    { printf '02:00:00:00:00:01 '; head -c32 /dev/urandom | base64; } >api.key
    "$S/check" "$1"
)
trial refusal "$CARGO_TARGET_DIR/debug/opendot-agent"
cat >> agent/Cargo.toml <<'TARGET'

[[test]]
name = "assist-e2e"
path = "src/main.rs"
harness = false
required-features = ["ul9-button"]
TARGET
build test --no-run --test assist-e2e >"$S/test.log" 2>&1
agent=$(sed -n 's/^ *Executable .* (\(.*\/assist_e2e-[[:xdigit:]]*\))$/\1/p' "$S/test.log")
[[ $agent == "$CARGO_TARGET_DIR"/* && -x $agent ]]
for ((i=0; i<10; i++)); do
    trial normal "$agent"
    trial disconnect "$agent"
    trial reject "$agent"
done
trial missing "$agent"
