# DL2 ALSA loop lab

`tools/dl2-loop.rs` plays raw speech through the real output chain into an ALSA Loopback card inside QEMU. It is a lab binary: no agent build links it, normal builds gain no dependency and no `libasound` link, and the agent reaches ALSA only through the `Sink` trait in `agent/src/pcm.rs`.

## Chain

`Attenuated` (100 percent, unmuted) → `Dl2` (96 kHz, two channels, S16LE, 960-frame blocks) → `AlsaSink` → `hw:0,0`. One second of 48 kHz mono, 96000 bytes, becomes 96000 frames, 384000 bytes of dual mono. There is no cue and no mixer.

## Input

- Standard input only: raw 48000 Hz mono S16LE, non-empty, an even number of bytes.
- No arguments. Any argument prints the usage and exits 2.
- Nothing goes to standard output. Exit 0 prints `ok bytes_in=… frames_out=…` on standard error. Exit 1 prints one `refused:` or failure line.
- Any `ALSA_*` environment variable refuses the run, so a configuration file cannot redirect the device.
- SIGINT and SIGTERM drop the queued audio and exit 1.

## Build

The binary is a dynamic aarch64 musl executable linked against the Buildroot `libasound.so.2`. With the toolchain environment sourced and `HOST` and `SYSROOT` set to the Buildroot host tree and its target sysroot:

```sh
. /workspace/opendot-toolchain/env.sh
HOST=/workspace/opendot-buildroot/out/build/host
SYSROOT=$HOST/aarch64-buildroot-linux-musl/sysroot
nice -n 19 rustc --edition 2024 --target aarch64-unknown-linux-musl \
  --cfg 'feature="announce"' -C target-feature=-crt-static \
  -C linker=$HOST/bin/aarch64-linux-gcc -C link-arg=--sysroot=$SYSROOT \
  -C opt-level=2 -C codegen-units=1 -o dl2-loop tools/dl2-loop.rs
```

The binary needs `libasound.so.2`, `libgcc_s.so.1` and the musl loader in the guest. The root file includes `proto.rs`, `console.rs`, `output.rs`, `pcm.rs`, `dl2.rs`, `alsa.rs` and `alsa_identity.rs` from `agent/src` with `#[path]`.

## Refusals before the device opens

`alsa_identity.rs` reads only `/proc/asound` and `/sys` and opens no PCM. It refuses unless all of these hold:

- `/proc/asound/cards` lists card 0, and every listed card has the id `Loopback`.
- Every `/sys/class/sound/card<N>` has `id` `Loopback`, a `device` link that is a direct child of `/sys/devices/platform` named `snd_aloop.*`, and a `device/driver` link ending in `snd_aloop`.
- The proc and sysfs card lists agree, and `/proc/asound/card0/id` reads `Loopback`.

The guest needs no `/proc/asound/card0/pcm0p/info`. After the open, `snd_pcm_info` must report a hardware PCM, card 0, device 0, playback and the id `Loopback PCM`.

## Device settings

Only `hw:0,0`, playback, nonblocking. Read-write interleaved, S16LE, 2 channels, 96000 Hz, period 960 frames, buffer 7680 frames, all read back and compared. `avail_min` is 960 and the start and stop thresholds are 7680. A clip shorter than the threshold starts at the drain.

## Sink behaviour

- Partial writes and a trailing partial frame are carried. `EAGAIN` and `EINTR` are retried inside bounded waits of 20 ms. A write with no progress for 2 s fails with `Stalled`.
- The drain starts once, then the sink polls the PCM state. Only `Setup` is completion; `Prepared` re-issues the drain. The wait is bounded by the queued time plus one second.
- A failed delay query, an underrun (`EPIPE`, `Xrun`) or an unexpected state fails the stream and drops the queued audio. There is no xrun recovery.
- A cancel flag or `discard` drops the queued audio. The sink then accepts a new stream.

## Tests

`alsa.rs` carries a fake PCM with virtual time. The tests cover partial writes, short and empty streams, the stall bounds, cancel and reuse after it, drain failures and the full `Dl2` chain. They run on the host with `cargo test --features announce`.
