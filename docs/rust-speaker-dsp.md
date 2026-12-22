# Rust speaker DSP

`speaker-dsp/` is OpenDot's own speaker engine for v1.1: an equalizer that only cuts, a fixed 100 Hz high-pass filter, limiters and a final ceiling. `tools/speaker-cal/` prepares and checks its profiles on a computer. Both follow the 13 safety invariants of `docs/speaker-tuning.md` (commit `fc0b5ea`, not yet on this branch). Nothing in the agent uses them yet, and **nothing here has played on an Echo**. All results below come from tests on a computer and under QEMU.

Both crates are written from scratch from public filter formulas (the RBJ biquads, Butterworth and Linkwitz-Riley filters). They contain no Amazon tuning, no values from an Amazon image and no code from another project, so `docs/upstream.md` has no entry for them. They are `MIT OR Apache-2.0` and `publish = false`.

## Signal path

The engine works on whole buffers in place, at 48 or 96 kHz, mono or stereo, in 64-bit floating point.

1. A value that is not finite becomes 0, everything else is limited to ±1. Stereo is averaged to one signal, because the Echo has one speaker; both channels get the same result.
2. Volume, 0 to 100 %, linear like the agent's, with a 20 ms ramp.
3. Equalizer of the profile, at most 32 filters. The step for the volume is chosen when a stream starts. Bypass skips only this stage.
4. Fourth-order Butterworth high-pass filter at 100 Hz.
5. Trim, which only lowers the level, and make-up gain, the constant 0 dB.
6. Peak limiters in four bands, split at 250, 1000 and 4000 Hz, with 5 ms look-ahead.
7. Full-band peak limiter with 2 ms look-ahead.
8. Limiter on average power over one second. It stands in for the heat of the voice coil and keeps its memory between streams.
9. Temperature step, then a clamp to full scale.
10. Gate for mute and volume 0. It closes in 5 ms and acts on sound that the look-ahead has already delayed.
11. **Ceiling**, −60 to −12 dBFS, rounded and clamped to a whole number of steps that never exceeds it. Nothing comes after it.

The latency is 7 ms. `tail_frames()` adds 20 ms for the filters to ring out.

| Limit | Threshold below the ceiling |
|---|---|
| Below 250 Hz | −9 dB |
| 250 to 1000 Hz | −6 dB |
| 1000 to 4000 Hz | −6 dB |
| Above 4000 Hz | −6 dB |
| Full band | −3 dB |
| Average power, RMS | −15 dB |

| Hottest sensor | Gain |
|---|---|
| Below 50 °C | 0 dB |
| 50 to 60 °C | −3 dB |
| 60 to 70 °C | −6 dB |
| 70 °C and more, unreadable, outside −40 to 125 °C, never read or older than 60 s | −12 dB |

A step down needs 3 °C less than its threshold. The rows without a believable reading count as the hottest step, so a first reading between 47 and 50 °C still plays 3 dB quieter.

These numbers are proposed starting values, not measurements of the driver.

## The 13 invariants

| # | Rule | Where it holds |
|---|---|---|
| 1 | A profile only describes tone | `profile.rs` knows only `limit`, `step` and three filter types. Any other line refuses the whole file. |
| 2 | Volume and equalizer only cut | Filter gains above 0 dB are refused. `tuning.rs` then computes every step on a dense grid from 10 Hz to half the rate and lowers all of them together until the highest point is at most 0 dB. A step that varies by more than 45 dB from 40 Hz to 16 kHz is refused. |
| 3 | Added loudness belongs to OpenDot | `MAKE_UP_DB` is a constant 0 in `engine.rs`. |
| 4 | High-pass filter always on | No profile field, argument or bypass reaches it. |
| 5 | Limiters always on | Same. A profile may only lower a threshold, to −40 dB at most. |
| 6 | Ceiling last | The last operation in `engine.rs`, after a clamp to full scale. |
| 7 | Filters checked before use | At most 32 per step, finite numbers, poles inside 0.9999 at both rates, a file of at most 16 KiB, then a trial with silence, impulses, square waves and noise. |
| 8 | Errors mean quiet and flat | `Tuning::load` always returns a usable tuning. Without a valid profile it is flat and the ceiling is at most −31 dBFS, whatever was requested. An engine failure silences the whole buffer and latches. `store.rs` leaves a marker while a profile is in use, so a crash makes the next start flat. |
| 9 | Unreadable temperature is the hottest | `heat.rs` |
| 10 | Amplifier limits independent | Kernel and agent. The crate cannot touch a mixer control and changes none of them. |
| 11 | One volume, never missing | The engine owns the volume and starts at 0. Volume 0 and mute are exact zeros. The agent must stop scaling (step 3 of the integration) and start at 0 without a stored value (step 5). |
| 12 | Changes only between streams | The profile is read once. `Engine` has no way to replace it, and bypass and step change only in `begin`. |
| 13 | Echo cancellation tested again | Not done. It needs an Echo and belongs to the integration. |

No path of `begin`, `process`, `set_level` or `set_temperature` allocates or frees memory; a test with a counting allocator checks it. The library forbids `unsafe` and denies `unwrap`, `expect`, `panic` and slice indexing outside tests.

## What the limits do not promise

- Every threshold is relative to the ceiling. Raising the ceiling by 6 dB raises the excursion and power limits by 6 dB as well, so it stays a separate, reviewed change.
- A band limit is exact inside its band. Near a split two bands share a tone and their outputs add. A full-scale tone leaves the bands at about −4.2 dB at 500 Hz and 2 kHz. The low band guards less and less towards its upper edge: −6.6 dB at 150 Hz, −3.8 dB at 200 Hz, −1.3 dB at 250 Hz. The full-band limiter still holds all of it at −3 dB.
- The average limiter reacts over about a second. The start of a loud passage is louder than −15 dB, and two to three seconds in it is still about 0.4 dB above.
- "Never louder than flat" holds for single steady tones. In mixed sound a cut can release a limiter, and another part of the sound can then be louder than in flat playback.
- The temperature sensors are on the board, not on the voice coil.

## Profile format

```
opendot-speaker-profile 1
amplifier max98396
source measured
limit low -12
step 30
low-shelf 200 -2 0.7
step 100
low-shelf 200 -6 0.7
peak 2500 -3.5 1.4
sha256 <hex checksum of everything above this line>
```

ASCII with plain line feeds, one space between words, at most 16 KiB. `source` is `measured` or `device-local`. `limit` lines are optional and name `low`, `low-mid`, `high-mid`, `high`, `full` or `average`, from −40 dB to the built-in threshold. There are 1 to 10 steps with rising percentages, the last one 100. A volume uses the first step that is not below it. A filter is `peak`, `low-shelf` or `high-shelf` with frequency (20 to 20000 Hz), gain (−24 to 0 dB) and Q (0.1 to 10, for shelves up to 0.7071). One wrong character refuses the file, never a part of it. The checksum finds damage; it is not a signature, so the content is still treated as untrusted.

## Calibration tool

```
cd tools/speaker-cal
cargo run --release -- fit MEASUREMENT.csv --measured > draft
cargo run --release -- seal draft profile
cargo run --release -- check profile
cargo run --release -- response profile --percent 40
```

It never plays or records. `fit` reads a frequency response exported from a measurement program (frequency and level per row) and proposes cuts. `seal` adds the checksum, runs the engine's own checks and writes the file with mode 0600. `response` prints the resulting curve. `fit` needs either `--measured`, for a measurement OpenDot made itself, or `--device-local`, for a profile derived from the user's own device; `seal` refuses to write such a profile into a Git checkout. The draft goes to standard output, so do not redirect a device-local one into a checkout either.

## Results

All of this ran on a computer, not on an Echo.

| Check | Result |
|---|---|
| Tests | 60 in `speaker-dsp`, 24 in `speaker-cal` |
| High-pass filter | More than 24 dB down at 50 Hz and 55 dB at 20 Hz, within 0.02 dB of the formula |
| Highest equalizer gain over random profiles | 0.000 dB |
| Independent review | 500 random profiles and 45,000 random calls, never above −3.00 dB relative to the ceiling |
| Average power over 1 s | At most −9.4 dB relative to the ceiling, for a fresh burst |

Highest peak for a full-scale input of three seconds, volume 100 %, flat tuning, relative to the ceiling in force:

| Input | 48 kHz | 96 kHz |
|---|---|---|
| Square, 100 Hz and 1 kHz | −3.00 dB | −3.00 dB |
| Square at a quarter of the rate | −4.90 dB | −5.78 dB |
| Sine, 1 kHz | −3.00 dB | −3.00 dB |
| Sine, 100 Hz | −8.58 dB | −8.58 dB |
| Impulse | −6.20 dB | −6.00 dB |
| Constant +1 or −1 | −8.10 dB | −6.00 dB |
| Random signs, random bit patterns | −3.00 dB | −3.00 dB |
| NaN, +Inf, −Inf | Silence | Silence |
| Subnormal numbers | Below −790 dB | Below −790 dB |

No output was ever NaN or infinite.

### CPU load on ARM64

The benchmark is a static `aarch64-unknown-linux-musl` build that plays loud sound in blocks of 960 frames. "Flat" has no equalizer. "Full" has 32 filters, the most a profile may have, so a real profile lies between the two.

| Tuning, rate, channels | Instructions per frame | Cycles per frame | Million cycles per second | Share of one core at 1 GHz | Time under QEMU |
|---|---|---|---|---|---|
| Flat, 48 kHz, mono | 310 | 603 | 28.9 | 2.9 % | 5.4 % |
| Flat, 48 kHz, stereo | 330 | 637 | 30.6 | 3.1 % | 5.5 % |
| Full, 48 kHz, mono | 528 | 904 | 43.4 | 4.3 % | 8.6 % |
| Full, 48 kHz, stereo | 545 | 933 | 44.8 | 4.5 % | 8.7 % |
| Flat, 96 kHz, mono | 310 | 603 | 57.9 | 5.8 % | 10.9 % |
| Flat, 96 kHz, stereo | 330 | 637 | 61.2 | 6.1 % | 10.8 % |
| Full, 96 kHz, mono | 528 | 903 | 86.6 | 8.7 % | 17.0 % |
| Full, 96 kHz, stereo | 547 | 935 | 89.8 | 9.0 % | 16.9 % |

At 48 kHz every case is estimated below 5 % of a core at 1 GHz. **At 96 kHz, the rate the agent patch uses, none is.** There, flat stereo needs a core of about 1.2 GHz to stay at 5 % and the full profile about 1.8 GHz. The clock of the MT8519 is not known here, so 1 GHz is an assumption, not the clock of the Echo.

The cycles are an estimate and neither a measurement nor a bound. `speaker-dsp/a55-cost.py` takes every instruction that ran under QEMU and adds up published Cortex-A55 latencies. It is too pessimistic in one way: it issues one instruction at a time, and the A55 can issue two. It is too optimistic in others: every access hits the first-level cache and no branch is mispredicted. At 96 kHz the band limiters alone use 46 KB, which may not fit in that cache; this could add some 20 to 40 cycles per frame.

QEMU translates ARM instructions on an x86 computer, so its time says little about a Cortex-A55. The table shows the median share of real time over seven runs on a busy computer. By this measure even the flat tuning at 48 kHz is above 5 %.

The engine was rewritten for vector instructions with bit-identical output. In runs side by side, the new version is 21 to 30 % slower than the old one (`f5e6901`) under QEMU, although it executes about half as many instructions with the flat tuning and natively on x86 takes about half the time. The likely reason, not checked, is that QEMU emulates vector arithmetic element by element. Only a measurement on the Echo can settle the real load.

To repeat the estimate:

```
cd speaker-dsp
cargo build --release --locked --example bench --target aarch64-unknown-linux-musl
aarch64-linux-gnu-objdump -d --no-show-raw-insn target/aarch64-unknown-linux-musl/release/examples/bench > bench.S
python3 a55-cost.py qemu-aarch64-static target/aarch64-unknown-linux-musl/release/examples/bench bench.S
```

## Integration

The agent change is ready as `speaker-dsp/agent-integration.patch`, tested but not applied here, so that this branch does not touch files other branches are changing. It is made against `t3-hp/speaker-output` (`653141b`) and also applies to `t3-hp/integrated-v1-candidate` (`007f24a`). With it, the agent passes its 414 and 2 tests and `clippy` with `speaker-output`, and `clippy` with `ul9-ring` as well.

```
git apply --index speaker-dsp/agent-integration.patch
git rm speaker-dsp/Cargo.lock
cargo test -p opendot-agent -p opendot-speaker-dsp --features opendot-agent/speaker-output
```

The last command adds the crate to the root `Cargo.lock`; commit it too. What the patch does:

1. **Workspace.** `speaker-dsp` becomes a member of the root workspace and loses its own `[workspace]` and profiles. The root sets `opt-level = 3` for this one package, because the agent is built for size. Call `process_s16le` and not the generic `process`: the generic one is compiled inside the agent and misses that setting. The workflow gets the new path of the build directory.
2. **Engine in the output.** The new `agent/src/speaker_tone.rs` holds one engine and `Speaker` passes every buffer through it at 96 kHz, after the rate conversion. It reads the temperature when a stream starts and at most every 10 s, and compares every sample with the ceiling once more. A failure latches the output, as a hardware failure does.
3. **One volume.** `Sink::owns_volume` tells `Attenuated` to stop scaling. A sink that forgets to forward it is only quieter.
4. **Tail.** `drain` plays `tail_frames()` of silence through the engine, so the last 7 ms are not lost.
5. **Start at 0.** The volume is 0 until Home Assistant or a stored value sets it. Today the agent starts at 50 %.
6. **Profile.** Read once at start from `/mnt/data/opendot/speaker/profile`, which must be a plain file of the agent's user with mode 0600. The marker is `/run/opendot-speaker-profile-in-use`. It is removed only after a clean stop of an output that has not failed.

`tools/speaker-cal` stays outside the workspace: it is a tool for a computer and its dependencies do not belong in the agent's lock file. Until the patch is applied, `speaker-dsp` stands alone for the same reason that keeps the patch separate, so the root `Cargo.toml` is unchanged. `.github/workflows/speaker-dsp.yml` checks both crates, and on ARM64 under QEMU it runs the benchmark and the tests of `speaker-dsp`.

### Rules for the caller

- **One engine for the whole process.** A new engine has no memory of the heat of earlier streams. With one engine per stream the average power reached −7.3 dB instead of −15 dB.
- **The rate must be the device's real rate.** A 96 kHz engine on a 48 kHz device has its high-pass filter at 50 Hz.
- **Call `begin` when the queue has been played or dropped.** The engine assumes that sound written ahead and not yet due was dropped. If it still plays, the average is up to 8 % too low with 80 ms in the queue.
- **After `Fault::Failed` do not call `stopped_cleanly`.** The next start must be flat.
- **The marker sees a crash of the process, not a reboot.** `/run` is empty after a watchdog reset or a power cut, so a profile that causes those is loaded again. A marker on `/mnt/data` would catch this, at the price of a write at every start and stop.
- `process_s16le` returns `Fault::Partial` for half a sample or half a frame and silences the buffer.

### Before it plays on an Echo

- Measure the CPU load on the Echo, and the driver's excursion and heat, which the thresholds only guess.
- Test echo cancellation again (invariant 13), because the limiters change the sound the microphones hear. Take the reference after the engine.
- The first playback follows the quiet test procedure and the Echo rules in `CLAUDE.md`.
