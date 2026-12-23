# echo64 microphone processing, and why its speaker DSP is excluded

Two rules apply to the userspace audio code of [echo64](https://github.com/b0bs0n/echo64). Two expert panels on the v1.0 candidate set them.

- **echo64's `dsp/` is excluded completely.** No file of it is in this repository, no package builds it, and none of its tables, curves or constants may be copied, refitted or ported ([reasons](#speaker-dsp-excluded)).
- **echo64's `mic/` runs only as a standalone process, and is off by default.** It is GPL-2.0-only. Linking it into the Rust agent, or loading it into the agent as an ALSA plugin, is strictly forbidden ([licence](#licence)).

Nothing here has run on an Echo.

## Source

Upstream commit `f42fe4edf980d4a2bbf0dd31d328e5c37efd9f66` (2026-12-20). `mic/` last changed in `a55b2ae` and is identical to `c5a3c40e50f50790cf8690796d0ffc564b021ea9`, which the rest of OpenDot's echo64 files come from. It sits in `buildroot/board/cannoli/echo64/mic/`, without `tools/export_lkww.py`, which converts wake word models that OpenDot does not use here.

Compare with that upstream commit to see every local change:

| Files in `mic/` | State |
|---|---|
| `echo_mic_dsp.*`, `echo_mic_flushlock.*`, `echo_mic_abi.h`, `flushlock/`, `test_echo_mic_dsp.c`, `tests/test_w1_safety.c`, `tests/test_lk_conformer.c`, `tools/fl_replay.c` | upstream, unchanged |
| `opendot_echo_micd.c`, `tests/opendot_reset.c` | OpenDot's, GPL-2.0-only: the standalone program and the proof of its reset |
| `Makefile`, `.gitignore`, `README.md` | changed or written by OpenDot |
| `LICENSE`, `SOURCE` | the licence text and the notice about the corresponding source, installed with the program |
| capture daemon, ring files, ALSA plugin, `echo-mic-ctl` and their tests | removed: they opened UL9 or were made to be loaded into another program |

### Licence

GPL-2.0-only. Upstream's `mic/flushlock/fft.c` has no SPDX line. It falls under echo64's `NOTICE`, which applies GPL 2.0 to files that do not say otherwise, and the upstream package recipe also says GPL-2.0-only. The existing notices are unchanged.

**None of these files may become part of the agent.** The agent links `wake-word`, which declares `Apache-2.0 AND BSD-3-Clause`, and, through `rustls` in builds with HTTPS, `ring`, whose licence includes Apache-2.0. Apache-2.0 is generally held to be incompatible with GPL-2.0-only, so a binary with both could not be distributed. Therefore:

- No echo64 `mic/` source is compiled or linked, statically or dynamically, into `opendot-agent` or any Rust crate of this repository.
- No ALSA plugin built from it is loaded by the agent. A plugin runs inside the process that opens the PCM, so that is linking too.
- No MIT or Apache-2.0 crate includes, translates or copies an `echo_mic_*.h` header.
- The code may run only as its own program that exchanges audio with the agent over a protocol OpenDot defines itself: [mic-ipc.md](mic-ipc.md). `mic-ipc/`, the client, is `MIT OR Apache-2.0`, was written without echo64's headers and shares no file with the program.

`tools/test-echo-mic-ipc.sh` checks this with `STEPS=separation`.

A search found no binary files, wake word models, foreign copyright lines or Amazon file names. `flushlock/lk_conformer.c` describes itself as an own implementation of the LiveKit v2 network; it was not compared with LiveKit's source.

## Package

`BR2_PACKAGE_OPENDOT_ECHO64_MIC` installs `/usr/bin/echo-micd`, its licence and its source notice in `/usr/share/licenses/echo-micd/`, and adds the user `echo-micd` (760). It is off by default and `opendot_cannoli_defconfig` does not set it, so the v1.0 image does not change. Nothing starts the program at boot, and the agent does not know it yet.

The source notice ends with the Git revision of the build. `tools/build-image.sh` passes it as `OPENDOT_REVISION`, and the package does not install without it. A revision that ends in `-dirty` has no matching public source, so an image with it must not be distributed. `make legal-info` archives the source and the licence. It needs the version in the recipe for that, and it does not save the recipe, which belongs to the corresponding source too.

Buildroot does not remove files when a package is turned off. A check at the end of every build, with the package on or off, stops it when a file of the removed daemon, plugin or speaker package is in the target, or when `echo-micd` is there without the package.

## Microphone path at 96 kHz

The agent owns this path. The comparison between upstream's removed daemon and the kernel tree `linux-6.12.120` with OpenDot's patches, `mt8519-amazon-cannoli.dts` and [mic.md](mic.md) stays here because an integration needs it. Nothing was read from a device.

| Item | What the processing expects | Kernel and DTS |
|---|---|---|
| Device | S32_LE, 96 kHz, blocks of 1920 frames | UL9, `hw:0,9`, 6 channels |
| Microphones, TLV320ADC5140 | m0, m1, m2 | `O26..O28 = I42..I44`: front right, front left, rear left; the fourth slot (`O29 = I45`) is not wired |
| References | left and right | `O30 = I40`, `O31 = I41` |
| Stale routes | none | more inputs exist on `O26..O31`; one left on would mix into a microphone or a reference |
| `Analog CH1..4 Mic Gain Volume` | upstream uses 20 dB | 0 to 42, 1 dB per step; the agent requires 0 dB |
| `Digital CH1..4 Out Volume` | 201 | 0 to 255, 201 = 0 dB |

The reference is what DL2 sends to the amplifier, taken after all of the agent's own processing and locked to the microphone clock. The amplifier's own gain comes later, so the canceller sees it only as a change of the echo path.

## Mute

The rule is that an `unknown` or `muted` switch means no captured audio. [mic.md](mic.md) defines how the agent establishes that: a declared switch polarity, a proven bound for the switch latency, direct CPLD readings less than 100 ms apart, a 250 ms hold and 350 ms of retained audio that is discarded on close. No live profile is approved, so `Ul9::open` refuses before it opens ALSA.

Upstream's daemon owned UL9 and judged the switch itself, from the input event device alone. Its audit found seven gaps that had to close before it could capture. `echo-micd` is now a program without a device, a switch or a file, which receives only blocks the agent's gate has released. That moves or closes each gap:

| Gap in the daemon that owned UL9 | Now |
|---|---|
| 1. The switch can be wrong without the daemon knowing | Closed here: `echo-micd` never judges the switch. The agent's direct CPLD readings decide |
| 2. Polarity is not verified | Not `echo-micd`'s any more. **Open for the agent:** its profile stays unapproved until the polarity is measured |
| 3. Switch and cut latency are not measured | The same: **open for the agent** |
| 4. A failed codec cut is only logged | Closed here: `echo-micd` has no mixer access and no rule depends on the cut. The agent's gate withholds the samples whether the cut worked or not |
| 5. UL9 keeps running while muted | Closed here: the agent may keep reading UL9 to watch the switch, but it sends nothing to `echo-micd` while the gate is closed |
| 6. A stalled capture delays the scrub for up to about 10 s | Closed: there are no ring files. A closing gate sends `MUTE_RESET` at once, and a program that has not confirmed it within 500 ms is killed, with no further call from the agent |
| 7. A crash leaves audio in the rings | Closed: audio lives only in the memory of the process, which ends with it. Core dumps are off and no other process holds a descriptor to its memory |

**What the reset proves.** `MUTE_RESET` starts the whole engine again: canceller, covariances, beamformer, overlap buffers, gain control, decimator and the program's own buffers. After it the output is bit for bit that of a new process, which the tests check at the level of the library and through the real process. The claim is that nothing heard before the gate closed can reach an output. It is not that every byte of memory is erased at that moment: the stack is overwritten, but registers and unused stack bytes may keep fragments until they are reused.

## Speaker DSP: excluded

echo64's `dsp/` is a speaker equalizer, compressor and limiter. An earlier branch carried it. It was removed for two independent reasons.

**Its values match Amazon's.** The 31-entry volume table in `cannoli_dsp.c` is identical, entry by entry, to the row that [TECHO5](https://github.com/HuskerMinion/techo5-dot) attributes to Amazon's `VolumeCurves.xml`. The comments call the driver equalizer "fitted natively at 96 kHz (0.108 dB RMS, 0.351 dB max…)" without naming the target of the fit; an error of a tenth of a decibel means there was a reference curve. The comparison was made with what TECHO5 publishes, not with Amazon's file, and it does not prove a licence violation. It does mean that nothing supports calling the values independent, and OpenDot does not ship Amazon's tuning.

**It is not safe as written.** Measured on the host before the removal, or read from the source:
- From volume 0.4 the chain amplifies bass beyond its input, by up to 18.86 dB, and 24.86 dB with the tone controls raised.
- `bypass` also skips the limiter, the high-pass filter and the thermal limits; a full scale 30 Hz tone then left at 0.00 dBFS.
- Without a state file the volume is about 67 %, not silence.
- An unreadable thermal zone counts as cold, so the thermal limit fails open.
- Its ultrasonic tone is added after volume and limiter, so volume 0 does not silence it.

Speaker processing in OpenDot has to come from its own design and its own measurements, under the conditions in [audio.md](audio.md). The branch `t3-hp/audio-dsp-aec` and the history of `t3-hp/echo-mic-daemon` before `5bbc04a` still contain the files, so neither may be merged or published. The processing here was taken from `5bbc04a..1ef8ecc` as one commit without that history.

## Integration contract

The agent keeps UL9 and the microphone gate. `echo-micd` gets only blocks the gate has already released, through the client `mic-ipc` ([protocol, limits and use](mic-ipc.md)). The agent does not depend on `mic-ipc` yet; this list is the work for v1.1.

Forbidden in every build: linking `echo_mic_dsp.c`, `echo_mic_flushlock.c` or `flushlock/` into the agent, and loading an ALSA plugin built from echo64.

- Capture needs the profile with references (`RouteProfile::WithReferences`), all three microphones and both references. `voice-input` today releases one decimated microphone, so it needs a second release path for the raw block.
- The gate delays microphones but not references. Line them up with `Pipeline::reference_offset()`.
- Call `gate_closed()` whenever the agent's gate closes for any reason, and discard a block whose `process()` was running when it closed. `echo_mic_fl_reset_queues()` is not a reset: it keeps `Y_ring`, which the beamformer reads 40 ms later, the canceller's filters and history, the covariances, the gain control and the direction. `tests/opendot_reset.c` shows the leak.
- The satellite opens UL9 with `Ul9::open_routed`. That call uses `TiCaptureOnly` with one microphone, and its mixer code (`voice-input/src/alsa/mixer.rs`) switches on only the four microphone routes and refuses to start when any other `O26..O31` input is on. Add a variant that also switches on `O30 I40` and `O31 I41` and restores them on close.
- That mixer code also requires 0 dB analog gain and digital volume 201. Upstream's daemon used 20 dB by default, so the processing has to be tried at this lower level.
- The result is 16 kHz mono in blocks of 320 frames. `AudioSource::read` in `agent/src/voice.rs` wants 512 samples, so a small queue has to regroup them. Clear that queue too when the gate closes. The processing adds about 30 ms by design, and the queue adds up to one block; neither was measured.

**Rejected: `echo-micd` owns UL9.** It would go around `Ul9::open` and its refusal, and it would need the gaps of the [table above](#mute) closed inside a second program.

**Wake word.** `echo-micd` cannot load a model and keeps the library's four wake slots off, so OpenDot's microWakeWord decides. It would then listen to the clean channel, whose level and noise differ from the single microphone it was tested with. The detection and false alarm tests must be repeated.

### Order

1. Speaker output and satellite service merge.
2. Mute polarity and latency are measured and a live profile is approved.
3. The standalone process joins the capture path as an option for v1.1, first against recordings.
4. Any later speaker processing changes the reference, so the canceller must be tested again after it.

## Tests

```
export QEMU_AARCH64=/path/to/qemu-aarch64
tools/test-audio-dsp-aec.sh
tools/test-echo-mic-ipc.sh
```

`CROSS_CC` and `CROSS_SYSROOT` default to the shared Buildroot output on the build host. `STEPS` selects steps. A step whose tool is missing is reported as `SKIP` and does not make a script fail unless `REQUIRE_ALL=1` is set, so read the last line. The workflow `mic-ipc.yml` runs the second script and the step `mic-host` of the first with `REQUIRE_ALL=1`. The step `identity` needs Docker.

| Script | Step | What it proves |
|---|---|---|
| `test-audio-dsp-aec.sh` | `mic-host` | upstream's canceller, safety and model tests, two identical runs of its replay, and the same with the release's floating point options |
| | `cross` | the release build for aarch64 musl has the right loader, needs only the C library and names no sound device |
| | `qemu` | upstream's tests on emulated aarch64; the program refuses to run without a socket |
| `test-echo-mic-ipc.sh` | `separation`, `reset-*`, `host`, `identity`, `qemu` | [mic-ipc.md](mic-ipc.md#tests) |

Results of 2026-12-22, with gcc 13.3.0 on the host, gcc 14.3.0 for aarch64 musl and QEMU 8.2.2:
- `test-audio-dsp-aec.sh`: `mic-host`, `cross` and `qemu` passed, in separate runs.
- `test-echo-mic-ipc.sh` with `REQUIRE_ALL=1`: 6 steps passed, none failed or skipped. The 31 tests passed three times (sanitizers, optimised build, aarch64) and the identity test once.
- Echo of the synthetic playback at the output, as the sum of squared samples: 25182436 without the reference, 0 with it. With another sound in the room 8480966 remains.
- Sound from before a reset, measured in silence after it: 0. Without the reset 30809 leaks, so the test can see a leak.
- Package in a minimal Buildroot 2026.02.3 configuration: the root filesystem has the three files with the revision, owned by root, and the user 760. `make legal-info` archives the source and the licence. The build stops without `OPENDOT_REVISION`, and the final check stops it when an `echo-micd` from an earlier build is left over.

Not tested:
- Anything on an Echo: no capture, playback, converter, real Mute switch, processor load, latency or memory use.
- Echo cancellation in a room. The tests cancel a synthetic echo without reverberation or loudspeaker distortion.
- A complete OpenDot image with this package.
