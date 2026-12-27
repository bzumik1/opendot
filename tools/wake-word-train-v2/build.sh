#!/bin/sh
# SPDX-License-Identifier: MIT OR Apache-2.0
set -eu
D=/workspace/od-wakeword3
T=$(dirname "$(realpath "$0")")
R=$D/run/round4/astra/${RUN_KIND:-full}
export RUSTUP_TOOLCHAIN=1.100.0 PATH="$HOME/.cargo/bin:$PATH" TMPDIR="$R/tmp"
set -- "$D"/run/astra-target/release/build/*/*/out
flags=""
for d do flags="$flags -Ldependency=$d"; done
rustc --edition 2024 -O --extern wake_word="$D/run/bench/libwake_word.rlib" $flags "$T/sweep.rs" -o "$R/sweep"
