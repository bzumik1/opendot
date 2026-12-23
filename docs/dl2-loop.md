# DL2 ALSA loop lab

`tools/dl2-loop.rs` plays raw speech through the real output chain into an ALSA Loopback card inside QEMU. It uses the `Sink` trait in `agent/src/pcm.rs`. An agent built with `speaker-output` uses the same converter for the [real speaker](announcements.md#the-speaker-output). This tool and the [HTTP player lab](player-loop.md) share `tools/loopback-pcm.rs` and link `libasound`.

## Chain

`Attenuated` (100 percent, unmuted) → `Dl2` (96 kHz, two channels, S16LE, blocks of up to 960 frames) → `AlsaSink` → `hw:0,0`. One second of 48 kHz mono, 96000 bytes, becomes 96000 frames, 384000 bytes of dual mono. There is no cue and no mixer.

## Input

- Standard input only: raw 48000 Hz mono S16LE, non-empty, an even number of bytes.
- No arguments. Any argument prints the usage and exits 2.
- Nothing goes to standard output. Exit 0 prints `ok bytes_in=… frames_out=…` on standard error. Exit 1 prints one `refused:` or failure line that ends with the sink fault, the halt error and the last errno, for example `(fault Some(Cancelled), halt Some(5), errno Some(5))`.
- The tool refuses any `ALSA_*` environment variable. Use only a controlled guest with the stock ALSA configuration, no user configuration and no physical sound devices. Environment checks alone cannot establish what a local ALSA configuration does.
- SIGINT and SIGTERM drop the queued audio and exit 1. If that drop fails, the line names the halt error.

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
- The sink polls the PCM state after requesting a drain. Only `Setup` is completion. `Prepared` re-issues the drain. The wait is bounded by the queued time plus one second.
- A failed delay query, an underrun (`EPIPE`, `Xrun`) or an unexpected state fails the stream and drops the queued audio. There is no xrun recovery.
- A cancel flag or `discard` drops the queued audio with `snd_pcm_drop`. If a stream was running and the drop succeeds, the sink then accepts a new stream.
- A failed drop is a halt failure. The sink keeps the first halt error, reports it as `Fault::Halt` and refuses every later `begin`, `write` and `drain` without a further prepare, write or drain on the device. The latch survives `discard`, `begin` and a format change. Only a new sink clears it, so the lab exits 1 and a new process is needed. The earlier fault, such as `Cancelled` or `Stalled`, stays visible until the next `begin`.
- The lab records the fault and the halt error after every write, drain, begin and discard, so a halt failure on a cancel is reported even though the cancel itself has no playback result. A run that ends normally but has a halt error still exits 1.

## Tests

`alsa.rs` carries a fake PCM with virtual time. The tests cover partial writes, short and empty streams, the stall bounds, cancel and reuse after it, drain failures, the full `Dl2` chain, a successful drop followed by reuse, a failed drop after a cancel, a stall, a drain failure, a format change and a discard, the latch across `begin` and reuse, and the report that the lab prints. They run on the host with `cargo test --features announce`.

## Verification at `63c3abf`

### Home Assistant

Run `tools/ha-core-check.sh AGENT MODE` with the static x86_64 agent built with `announce,simulated-voice-input`. Home Assistant Core 2026.12.2 ran on a Docker internal network. No external media or physical devices were used.

| Mode | Checks | Result |
| --- | ---: | --- |
| media | 141 | Three-second stereo MP3 at 44.1 kHz, separate 440 Hz and 1000 Hz tones, 100% and 35% volume, muted playback, proxy bypass refused without a fetch, successful playback afterwards |
| announcements | 233 | Plain media without a cue, announcements with a cue, changes while playing, stop, interruption by Assist, reconnect and restart |
| answers | 261 | Existing Assist responses |
| simulated-dl2 | 173 | DL2 format, timing, level and stop |
| simulated-dl2:control | 29 | Original format rejected as expected |

All passed without a traceback or a blocking call warning. The standalone ESPHome client check passed 243 checks including the default build. The release executables used in earlier runs matched the integrated builds byte for byte. The default executable also matched its pre-media baseline. The host agent passed 346 tests with all features and ignored tests included. Formatting and all-feature Clippy with warnings denied passed. ARM64 user-mode QEMU passed 81 selected tests covering ALSA, identity, DL2, PCM and plain media.

The first DL2 regression run reported 551.56 Hz when muting a 550 Hz tone. The pitch check counted a negative sample followed by silence as another rising crossing. Appending zeros reproduced the difference on a fixed signal. The corrected measurement excludes trailing silence, keeps the 0.1% tolerance and tests multiple cut phases and a genuinely wrong pitch. The two Python suites passed 43 and 3 tests.

### ARM64 ALSA

The [earlier replay](dl2-loopback.md) passed already converted samples to aplay. This run fed the mono source into the Rust lab inside Linux 6.12.120 on a QEMU Cortex-A55. The guest had one ALSA Loopback card, no NIC and verbose ALSA procfs enabled. The PCM status showed interleaved S16_LE, two channels, 96000 Hz, 960-frame period and 7680-frame buffer during playback and a closed playback device afterwards.

Start `arecord` on loopback `hw:0,1` with those parameters, raw format and fatal errors. Allow 200 ms of startup time, then feed the lab on `hw:0,0`. Record one extra second. Search the recording for the entire reference at 384-frame offsets to allow for initial silence. Require a second comparison against a copy with one frame changed to fail at the same offset.

| Source at full volume | Mono input bytes | Exact match against the software output |
| --- | ---: | ---: |
| Synthetic Assist response, 550 Hz | 96000 | 384000 bytes |
| Synthetic MP3, both source channels | 288000 | 1152000 bytes |

Home Assistant used its ESPHome FFmpeg proxy. The reference was the agent's captured 96 kHz output. For the MP3 lab input, the same container separately decoded the same MP3 with FFmpeg to 48 kHz mono S16_LE. Both comparisons passed and both mutations failed with the documented build and a separate optimized build. These stages ran separately. This does not measure live network scheduling or prove a complete physical playback path.

### Faults and boundaries

- Stopping the writer for 300 ms during playback took the kernel from RUNNING to XRUN. After resuming, the lab reported Xrun and exited 1. A fresh process played the entire clip.
- TERM while running produced Cancelled, exit 1 and a closed PCM. The next process succeeded.
- Hiding sysfs or the ALSA procfs tree in the guest independently caused refusal. Restoring both allowed playback.
- Inputs of 2, 96, 960, 1920 and 3840 bytes completed with the expected frame counts. Empty, one-byte and 95999-byte inputs failed. The final length check cannot retract audio already played before EOF.
- An early fake PCM could spin indefinitely on repeated interrupted waits or zero writes with immediate readiness. The sink now backs off when no progress is made. The tests for both cases finished on the host and ARM64.

The simulated output and this lab cannot demonstrate safe amplifier settings, audible quality, hardware mute or isolation of live microphones. Before physical duplex use, verify that cancelling playback has actually silenced the output before microphone samples can reach Assist. Plain media is [paused for a spoken answer](media-player.md) and then continues; at `63c3abf` it ended.
