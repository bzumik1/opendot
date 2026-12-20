#!/bin/sh
set -eu
work=$PWD/target/aloop-ci
root=$work/sysroot
export CARGO_TARGET_DIR="$work/cargo"
link="-Ctarget-feature=-crt-static -Lnative=$root/usr/lib -Clink-arg=$root/usr/lib/Scrt1.o -Clink-arg=$root/usr/lib/crti.o -Clink-arg=$root/usr/lib/crtn.o -Clink-arg=--sysroot=$root -Clink-arg=--dynamic-linker=/lib/ld-musl-aarch64.so.1"
export RUSTFLAGS="--cfg opendot_aloop $link"
cargo test --locked --target aarch64-unknown-linux-musl --release --no-run \
    -p opendot-agent --bin opendot-agent --features announce,simulated-voice-input --message-format=json-render-diagnostics >"$work/build.json"
bin=$(jq -ser 'map(select(.target.name=="opendot-agent" and .profile.test and .executable)) | if length==1 then .[0].executable else error("missing or duplicate test binary") end' "$work/build.json")
cp "$bin" "$work/test-agent"
cargo build --locked --target aarch64-unknown-linux-musl --release \
    -p opendot-agent --bin opendot-agent --features announce,simulated-voice-input
cp "$work/cargo/aarch64-unknown-linux-musl/release/opendot-agent" "$work/opendot-agent"
export RUSTFLAGS="--cfg opendot_ul9 $link"
cargo test --locked --target aarch64-unknown-linux-musl --release --no-run \
    -p voice-input --lib --message-format=json-render-diagnostics >"$work/ul9.json"
bin=$(jq -ser 'map(select(.target.name=="voice_input" and .profile.test and .executable)) | if length==1 then .[0].executable else error("missing or duplicate UL9 test binary") end' "$work/ul9.json")
cp "$bin" "$work/test-ul9"
cargo build --locked --target aarch64-unknown-linux-musl --release \
    -p opendot-agent --bin opendot-agent --features ul9-input
cp "$work/cargo/aarch64-unknown-linux-musl/release/opendot-agent" "$work/agent-ul9"
