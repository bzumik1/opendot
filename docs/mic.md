# Microphones

Part of #21 ("Hardware: Microphones: both SKUs"). This is the first part of the capture path for `cannoli`: what the UL9 capture should hold on the TLV320ADC5140 board (the bench unit and `echo1`) and on the AK5704 board, a host tool that checks a capture against that, and the tests that a future AEC and an optional ultrasonic presence detector need. **Offline only:** nothing here ran on an Echo, no PCM was opened, nothing played, no mute state was read or changed, and no real sound was recorded or stored. The tool lives apart from the agent (`agent/`) and from the audio output work (#26): `tools/micprobe/` is its own Cargo workspace, and this page is its only document.

## What is known, and how

Each row says where the fact comes from. **Measured (OpenDot)** is evidence from the bench unit under OpenDot's mainline kernel. **Measured (TECHO5)** is a measurement TECHO5 reports on one unit under Amazon's 5.4 kernel (Fire OS 8349), on the TLV320ADC5140 board unless it says otherwise; OpenDot has not repeated it. **Source** is read from echo64's driver and device tree as OpenDot ships them, not run. **Assumption** has no evidence yet.

| Fact | Status | Evidence |
|---|---|---|
| The bench unit has a TLV320ADC5140; `cannoli-board-probe` picks it and the card `mt-snd-card` registers | Measured (OpenDot) | Phase 5b full-OS `dmesg`: `detected mic ADC: TI TLV320ADC5140`, `tlv320adcx140-codec 3-004c: Reset GPIO not defined`, `#0: mt-snd-card` |
| `echo1` has the same ADC, amplifier and LED SKU as the bench unit | Measured (OpenDot, read-only) | #1 inventory note of 2026-12-18 |
| Both codec drivers are built in (`SND_SOC_MT8519_MENDOCINO` selects `SND_SOC_TLV320ADCX140` and `SND_SOC_AK5704`) | Source | echo64 patch `0016` |
| UL9 is PCM device 9 of card 0 and reads the AFE outputs O26–O41; DL2 is device 1 | Source | `mendocino.c` (front-end order), `mt8519-afe-pcm.c` routes `{"UL9", NULL, "O26".."O41"}` |
| ETDM1_IN (the mic ADC) lands on AFE inputs I42–I57; the TDM link is forced to 96 kHz, 4 slots, 32 bits, `dsp_b`, BCLK inverted, MCLK 24.576 MHz | Source | `mt8519-afe-pcm.c` routes `I42..I57 ← ETDM1 Capture`; DTS `&afe` `etdm1-in-force-*`, `/sound` `etdm1-in-fix-*` |
| TLV board: `O26 I42`, `O27 I43`, `O28 I44`, `O29 I45` put ADC slots 0–3 on UL9 channels 0–3 | Measured (TECHO5) on 5.4; Source on mainline (the switches exist) | TECHO5 `echod/internal/hardware/mic/device_cannoli.go` (`cannoliControls`, `cannoliTIMainlineControls`) |
| Mainline TLV driver also needs `CH1..4_ASI_EN Switch` = 1 and `Digital CH1..4 Out Volume` = 201 (0 dB) | Assumption (TECHO5 code for mainline, no measurement published) | same file |
| AK5704 board: the routes are reversed, `O26 I45`, `O27 I44`, `O28 I43`, `O29 I42`, so UL9 channels 0–2 are the same three microphones and channel 3 is the AK5704's unwired slot 0 | TECHO5 statement; no AK5704 unit at hand | `cannoliAKMControls`, `ak5704_cannoli.go` (chip controls: PLL clock mode, 32-bit, TDM128, ADC1A/1B/2A/2B on) |
| UL9 opened 6 channels at 96 kHz, `S32_LE`, samples left-aligned in 32 bits | Measured (TECHO5) | `cannoliMicChannels = 6`, `cannoliMicRate = 96000`, `micFull = 1 << 31` |
| ch0–ch2 are microphones (quiet room −57 to −60 dBFS RMS, speech −46 to −51); ch3 stays at about −80 dBFS whatever is said (unwired input) | Measured (TECHO5, 2026-11-21) | `device_cannoli.go` |
| ch0 front-right port (between Volume-Up and Mute), ch1 front-left (between Mute and Volume-Down, the corner of the L), ch2 rear-left (between Volume-Down and Action); the rear-right corner is the unpopulated MK3. Legs about 22.5 mm | Measured (TECHO5, 2026-11-23 and 2026-12-13) | `device_cannoli.go`, `geometry_cannoli.go` |
| `O30 I40` and `O31 I41` put DL2's two channels on UL9 channels 4 and 5: the digital playback before the MAX98396, on the microphones' own memory interface and clock | Measured (TECHO5, 2026-11-22) on 5.4; Source on mainline (`{"O30", "I40 Switch", "I40V"}`, `{"O31", "I41 Switch", "I41V"}` through the virtual DL source) | `cannoliStreamRef`, `cannoliRefControls`; `mt8519-afe-pcm.c` |
| The microphones hear the speaker 8 samples at 16 kHz (0.5 ms) after that reference, ch2 9 samples; same polarity; ch2 hears the speaker 6 dB less than ch0/ch1 | Measured (TECHO5, five runs) | `device_cannoli.go` |
| Mute state on mainline: CPLD line 4 as `gpio-keys` switch `SW_MUTE_DEVICE` (`0x0e`), active-low (`MUTE_STATE_L`); the button is `KEY_MUTE` on CPLD line 3 | Source (DTS `mute_switch`, `mute_button`) | `mt8519-amazon-cannoli.dts` |
| The switch reads 1 while muted | Assumption (follows from active-low and TECHO5's reading of the same latch on 5.4; not read under OpenDot) | |
| The latch cuts the microphones in hardware, before software sees the key | TECHO5 statement for the 5.4 driver (`HardwareActs`), not measured; the latency TECHO5 uses (500 ms) is marked there as unmeasured | `privacy/platform_donut.go` |
| What a cut looks like in the UL9 data (digital zero, the converter's noise floor, or nothing) | Unknown | |
| Whether the MEMS microphones and the ADC pass anything above 20 kHz | Unknown | |
| The mainline AFE accepts a 6-channel UL9 open with the switches above, and no channel is shifted | Unknown | |

The full UL9 layout the tool checks against (`Layout::ul9`):

| UL9 ch | AFE out | TLV320ADC5140 board | AK5704 board | Role |
|---|---|---|---|---|
| 0 | O26 | I42, ADC slot 0 | I45, ADC slot 3 | mic0, front-right |
| 1 | O27 | I43, slot 1 | I44, slot 2 | mic1, front-left (corner) |
| 2 | O28 | I44, slot 2 | I43, slot 1 | mic2, rear-left |
| 3 | O29 | I45, slot 3 | I42, slot 0 | unwired |
| 4 | O30 | I40 (DL2 left) | I40 | reference 0 |
| 5 | O31 | I41 (DL2 right) | I41 | reference 1 |

### Why one stream

WallView's canceller (`docs/aec.md` there, #165/#334) had to take its reference from a second card through a second `arecord`. That cost it a 4–9.5 ms start skew between the streams, a delay estimator, realignment after every overrun, a FIFO between two threads and 40–72 ms of added latency. Here the reference arrives in the same frames as the microphones, from the same memory interface and clock, so the two cannot drift or start apart, and an overrun drops microphones and reference together. OpenDot should keep it that way: open UL9 with all six channels and never take the reference from anywhere else. Two other WallView findings carry over: every threshold is relative to tracked levels, never to an absolute scale, and the AEC's output must never be louder than its input.

### A synchronous reference is not a zero delay

Capturing DL2 in UL9 makes the reference **sample-synchronous** with the microphones: one clock, one memory interface, one frame counter. It does not make the echo arrive at the same time as the reference. The reference is tapped at the AFE interconnect (`O30`/`O31` from `I40`/`I41`), before `ETDM2_OUT`. Everything after that tap delays the echo and is not in the reference:

- the `ETDM2_OUT` serialiser and the MAX98396's input stage, its interpolation and its own DSP (the safe mode and ramps that #26 sets are part of this path);
- the class-D stage, the driver and the enclosure, then a few centimetres of air to each port (about 0.1 ms per 3.4 cm);
- the TLV320ADC5140's (or AK5704's) decimation filter and the `ETDM1_IN` deserialiser before the AFE.

TECHO5 measured the sum as 8–9 samples at 16 kHz (0.5 ms) under Amazon's 5.4 kernel. Under OpenDot the AFE configuration, the amplifier settings of #26 and the converter driver all differ, so that number is a starting point, not a constant. What the synchronous capture removes is everything WallView had to fight: start skew between two streams, drift between two clocks, realignment after every overrun, and a FIFO between threads. What remains:

- **A bulk delay still has to be estimated**, once per configuration: on the first playback after the capture opens, by the same cross-correlation `micprobe` uses (`sync.rs`, refined at 96 kHz), and the AEC's filter starts that many samples back minus a margin of a few samples, so it never has to model a non-causal tap.
- **It must be checked, not tracked.** With one clock the lag cannot drift; a lag that changes while the stream runs is a fault (a slot or sample shift, a changed amplifier setting, a reopened stream with another configuration), so the AEC resets and re-estimates rather than following it. `micprobe`'s lag track reports exactly that as a `jump`.
- **The echo tail is separate from the bulk delay.** The adaptive filter still covers the room's response after the direct path (WallView measured 20 dB down within 2–4 ms and a tail 30–35 dB down at 64 ms); the bulk delay only says where that filter starts.
- **Per microphone.** ch2 hears the speaker about 1 sample later at 16 kHz and 6 dB quieter than ch0/ch1 (TECHO5), so a per-microphone canceller uses per-microphone delays, and a mix before the canceller takes the earliest.
- **The reference is the digital signal, not the speaker's.** It holds none of the amplifier's limiting or the speaker's distortion; the nonlinear residual is the suppressor's job, as in WallView.

## `micprobe`

`tools/micprobe/` is a standalone Rust crate (std only, edition 2024, its own `[workspace]`, so the root workspace and its CI do not build it; `.github/workflows/micprobe.yml` does, see [CI](#ci)). It builds for the host and statically for `aarch64-unknown-linux-musl` (about 450 kB).

```
micprobe synth   --scenario idle|playback|double-talk|dropout|slot-shift|mute-cut|ultrasonic [--sku ...] [--seconds S]
micprobe analyze [--sku tlv320adc5140|ak5704] [--mute unknown|muted|unmuted] [--expect-frames N] [--max-seconds S]
micprobe mute    --input /dev/input/eventN [--polarity unverified|set-is-muted|set-is-unmuted] [--source poll|events] [--samples N] [--interval-ms M]
```

`synth` writes a synthetic UL9 capture (raw `S32_LE`, 6 channels, 96 kHz) to stdout. `analyze` reads raw UL9 frames from stdin, keeps them in memory only (at most `--max-seconds`, default 10, hard limit 120), writes nothing to disk and prints statistics, never samples. Exit code 2 on a usage or input error; exit code 3 when the input ends in a partial frame (the report is still printed, with `input=truncated` and the gate forced closed, `final=closed:fault`). On the bench this would one day be a pipe, `arecord … | micprobe analyze`, with no file in between; that step is not taken here (see [Before any device step](#before-any-device-step)).

### Pipeline

```
UL9 frames (96 kHz, 6 × S32)
  → mute gate (mic channels only; references untouched)
  → front end, per channel f32 at ±1.0
       ├─ wideband tap: the three gated microphones at 96 kHz, unfiltered   (future, optional, passive)
       └─ voice branch: 241-tap Kaiser low-pass (8 kHz, β 7), ÷ 6 → 16 kHz
                         microphones and references through identical filters → AEC → Assist
```

The mute gate comes first, so neither branch ever sees a sample the gate has not released. The wideband tap is split off before any filtering, so a later ultrasonic detector gets the full band without changing the voice path, and the voice branch is the same whether the tap is on or off.

`split::Pipeline` ties the two together for a block-by-block caller, who calls `anchor()`, then `observe()` for each reading, then `process()` (see [Time](#time-readings-against-the-audio)). In every block in which the gate closed, and in every block while it is closed, it clears the microphone decimators' history before and after the block and zeroes the block's wideband and voice microphone outputs. So no filter tail of retracted audio reaches either branch after a close, and the first voice sample after a reopen is computed only from released input. A block whose channels differ in length, or that lacks a channel, is a fault, not a panic: the gate closes, the block gives empty outputs and is not counted in the gate's frames.

**The microphones and the reference stay in step.** A canceller needs voice sample *n* of every microphone and of both references to cover the same input frames.

- **A discard clears history, not phase.** Closing the gate zeroes the samples in the microphone decimators, but keeps their position in the group of 6 frames. Before this, a discard restarted the microphones' position and not the references', so with blocks that are not a multiple of 6 frames every closed block could lose a microphone sample: 96 in 1 s of mute at 1000 frames per block, 1312 in 20 s.
- **A real break restarts both.** `xrun()`, `fault()` and a malformed block end the continuity of all six channels, so they clear the history and the position of the microphones and the references together. The caller that reports an xrun must drop both streams' older output too; sample counts before and after it do not join.
- **An anchor jump closes the gate but restarts nothing.** The six channels come from the same frames, so they stay in step with each other; the reference has a splice there.
- **The microphones are late by a constant.** The gate delays them by the retention, 16 320 frames or exactly 2720 voice samples (170 ms), and does not delay the references: voice microphone sample *n* + 2720 belongs to reference sample *n*, plus the echo's own lag. The canceller must delay the reference by that much. The delay stays the same across mutes and restarts, and changes only with `Policy`.

`analyze` is different: its statistics (levels, identification, synchronisation, continuity, wideband probes) read the raw capture **before** the gate, because they describe the stream, not what the agent would pass on. Only its gate lines model the mute. The report says so in its `analysis=pre-gate …` line. The agent must never take audio from that path.

### What it reports

- **Format**: frames, seconds, and `trailing_bytes` (a partial frame at the end of the input).
- **Per channel**: role, activity (`digital-zero`, `constant`, `live`), RMS and peak dBFS (RMS re 2³¹), clipped samples, share of exact zeros, share of samples with a non-zero low byte (a 24-bit converter left-aligned in 32 bits leaves it zero, the DL2 reference does not), DC.
- **Identification**, in three lines that are kept apart:
  - `converter=` (`consistent`, `unverifiable`, `mismatch`): every mic slot live; the quiet converter slots are exactly the unwired ones, a slot being quiet when it is digital zero or at least 12 dB under the loudest mic slot (TECHO5's room shows about 20 dB); a single quiet slot elsewhere is reported as a slot rotation with its offset. All mic slots silent is `unverifiable` (a mute cut, routes off, converter asleep or no clock), not a pass.
  - `reference=` (`silent`, `partly-silent`, `live-unproven`) and `reference_proof=`: always `unproven`, with the reason or with `origin=unattributed echo_compatible=chN`. `echo_compatible` means that every live microphone has a confident lag behind ch4/ch5 at 16 kHz and at 96 kHz, that the lag is at least 17 samples at 96 kHz, and that the full-rate peak is under 0.98. The lag limit is there because two microphones can hear one source up to 9 samples apart (16 with the margin of the search between microphones), in either direction: a noisy copy of one microphone in the reference slot can lead the others by that much and is below the 0.98 peak, so a shorter lead says nothing about a speaker. TECHO5's echo lag is 48 samples. **Even `echo_compatible` does not say the signal is DL2**: a microphone copy delayed elsewhere by more than 16 samples looks the same. That proof needs a known signal played on the bench (step 4 below).
  - `identification=` is `mismatch` on a converter mismatch or uneven channels and `unverifiable` otherwise; a capture alone never makes it `consistent`.
  - `mic_order=assumed`: which physical port feeds which slot (ch0 front right, ch1 front left, ch2 rear left) is TECHO5's statement for one unit on Fire OS 5.4. Nothing in one capture can tell the ports apart (swapping two microphone slots changes none of the checks above), so the report never calls the order verified; that needs a known source at a known position on the bench.
- **Synchronisation**, only with a live reference: per microphone, the lag behind the reference at 16 kHz (search 0–320 samples, 0–20 ms), refined at 96 kHz within ±8 voice samples; peak, peak-to-sidelobe ratio and polarity; a lag track over 0.5 s windows with every jump. The estimator is normalised cross-correlation of first differences (a cheap whitening). A lag is confident only if all of these hold: at least 1024 overlapping samples, at least 16 sidelobe lags to compare against, a finite peak-to-sidelobe ratio ≥ 2 (with no sidelobes it is reported as 0, never infinite), and a peak ≥ max(0.05, 6/√overlap), so two independent noises cannot pass by chance on a short window. Between microphones, the lag against mic0 within ±16 samples at 96 kHz: the L is 31 mm at its longest, 0.09 ms or 9 samples, so a confident larger lag points at a slot or sample shift. The synthetic lags (48/48/54 at 96 kHz) are test inputs taken from TECHO5's 8/8/9; no test treats them as OpenDot's values.
- **Continuity**: leading zero frames (the stream start, not counted as a loss); `missing_frames` against `--expect-frames`; and every run of at least 1 ms of exact zeros, with its kind:

  | Kind | Condition | Meaning |
  |---|---|---|
  | `dropout` | every channel zero, and the references live both before (within 10 ms) and after it, or the run ends the capture | a zero-filled gap while playing: real microphones and a playing DL2 never give that |
  | `ambiguous-all-zero` | every channel zero, references silent around it | could be a dropout, or a mute cut with nothing playing: not counted as a dropout |
  | `converter-silent` | every converter slot zero, the references not | the converter or its clock stopped while DL2 ran |
  | `mics-silent` | the three microphone slots zero, the unwired slot not | the pattern a mute cut is expected to give |

  Slot events, per 10 ms block, only in blocks with at least two converter slots not exact zero: `slot_shift` when the single quiet slot moves away from the unwired one for two blocks in a row (a rotation), `slot_silent` when an additional slot goes quiet (a dead or cut microphone), `slot_back` when it returns. A dead microphone is therefore `slot_silent`, never a shift.
- **Truncated input**: trailing bytes that do not make a whole frame mean the stream ended mid-frame; the gate gets a fault and stays closed (`input=truncated trailing_bytes=N gate=forced-closed`) and the exit code is 3.
- **Uneven channels** (only through the library; the raw format cannot express them): the common length is analysed, `input=uneven-channels`, the gate is forced closed and the identification is a `mismatch`.
- **Wideband**: the level of a sine at 21, 25, 30, 35 and 40 kHz on each live microphone (Hann-windowed single-bin DFT). Passive measurement only; nothing is generated.
- **Gate**: the decision for the given `--mute` reading over the whole capture, frames released, final state and every event.

## Mute

OpenDot never writes the mute state, and this tool cannot. The gate reacts to readings only, and is built so that any doubt closes it:

| Reading | Gate |
|---|---|
| none yet | closed (`no-reading`) |
| `unknown` (no input device, ioctl failed, bitmap too short, queue overflow) | closed (`unknown`) |
| fault (truncated input, channels of different length or missing, or a caller's `fault()`) | closed (`fault`), reading and clock forgotten |
| the caller's `xrun()` | closed (`xrun`), reading and clock forgotten |
| no anchor, frames the anchor does not cover, an unclear or jumping anchor, a reading from before the last discontinuity or more than 100 ms ahead of the audio | closed (`unsynced`) |
| `unmuted` taken no later than a reading already seen | closed (`out-of-order`) |
| taken 100 ms or more before the current frame, also across blocks with no new reading | closed (`stale`), the hold is forgotten |
| `muted` | closed at once (`muted`) |
| `unmuted` for less than 250 ms | closed (`settling`) |
| `unmuted`, but every microphone exactly zero for 50 ms | closed (`suspect-cut`), event `SuspectCut`, and the 250 ms hold starts again when data returns |
| `unmuted`, but one or two of the three microphones exactly zero for 50 ms | closed (`partial-cut`), event `PartialCut` with the number of silent microphones, and the 250 ms hold starts again when all of them have data |
| `unmuted` for 250 ms of fresh readings, data present | open |

Every close forgets when the switch was last unmuted, so after any of them the next fresh `unmuted` reading starts a full 250 ms hold; nothing from before the close counts towards it. A `muted` reading closes the gate whatever its time says.

### Time: readings against the audio

A reading that waits in a queue is older than it looks. Each reading is therefore a `TimedReading` with the monotonic time at which it was taken, `ReadingQueue` carries that time, and the gate has no way to accept a reading without one. Counting the age from delivery leaked 4, 9, 19 and 39 ms after the press at a 99 ms polling interval, a 70 ms switch latency and queue delays of 5, 10, 20 and 40 ms; the tests keep that as a negative control.

The caller ties the two time lines together with an `Anchor` before each block: "frame `frame`, in the gate's own count (`gate.frames()`), was captured at `mono_ns`, give or take `uncertainty_ns`". What the gate assumes and does:

- **One clock.** The anchor and the readings use the same monotonic clock. The time of a reading is taken **before** the `ioctl` (`MuteSensor::read_timed`), so a slow read makes it older, never younger.
- **The anchor lies at or after the end of the block** it precedes. Frames it does not cover are not released (`unsynced`).
- **An anchor may be late, never early.** If `mono_ns` is later than the real capture time, readings look older and the gate closes sooner. If it is earlier than the real time by more than `uncertainty_ns`, readings look younger and the excess comes off the guarantee. The gate cannot see a constant error of that kind, so the caller must take the time after the frames were captured (or the ALSA timestamp with its error).
- **Rounding and uncertainty count against opening.** The age is measured from the earliest frame the reading can belong to and the hold from the latest one, never before the frame being processed.
- **Unclear synchronisation closes.** An anchor that disagrees with the previous one by more than 5 ms, runs backwards, or is uncertain by more than 5 ms closes the gate at once, discards the retention and forgets the reading. So do `xrun()` and `fault()`. After them only readings taken after the next anchor count. Lost frames that nobody reports are noticed only once they add up to more than 5 ms between two anchors; a smaller loss shifts the mapping with the new anchor.
- **Polling plus delivery must stay under 100 ms.** Otherwise the reading goes stale before the next one arrives and the gate does not open: a 99 ms interval with any of the queue delays above releases nothing at all. Poll every 10 ms.
- **Intervals round towards safety** at rates such as 44.1 kHz: the hold and the switch latency (a part of the retention) up, the accepted age, the sync error and the zero run down.

- **Retention.** Released audio is delayed by the retention, 170 ms = the oldest reading the gate accepts (100 ms) + the assumed switch latency (70 ms). When the gate closes, everything still in the delay line is discarded, and while it is closed it feeds zeros. A sample is released 170 ms after its capture, and only while the gate holds an `unmuted` reading taken less than 100 ms earlier, so that reading was taken more than 70 ms after the sample. If the switch's state reaches user space within 70 ms of the press, no sample captured after the press is released, whatever the polling interval and the queue delay, provided the switch is still muted when a reading looks at it or the event source (below) caught its edge (the simulation with a 190 ms polling interval and the old 100 ms buffer leaked 90 ms; with this rule it leaks nothing, and it does leak once the real latency exceeds 70 ms, which the tests show on purpose).
- **The latency is an assumption, not a measurement.** 70 ms is an engineering margin for the `gpio-keys` debounce, the interrupt and the `ioctl`. The device tree sets that debounce to 50 ms for `mute_switch` (`debounce-interval`, read from the source, not run), so only about 20 ms are left for everything else; nobody has measured how long the CPLD takes to change line 4 after the button, or how the line relates in time to the cut (TECHO5 uses 500 ms, marked there as unmeasured too). `Policy::assumed_switch_latency` is the one number to replace once bench step 3 has measured it. The gate itself proves only the rule above, given that number. **That the hardware cut removes the microphones' signal is not proven either**: it is TECHO5's description, and `NonZeroWhileMuted` and bench step 3 below exist to check it. Until both are measured, the software gate is the only mute OpenDot relies on.
- **Readings.** `MuteReading::from_switch_bits` reads `SW_MUTE_DEVICE` from an `EVIOCGSW` bitmap (bit set is muted, a missing or short bitmap is unknown); the device read below gives the gate its readings.
- **`NonZeroWhileMuted`.** An event, not a failure: microphones not exactly zero for 50 ms while muted. Whether that is normal (the cut removes mic power but the ADC still digitises its own noise) or a cut that does not reach the data is the first thing to measure. The gate is closed either way.
- **References** pass untouched: they carry the playback, not the room.

### Reading the switch (`mute_sensor.rs`)

`MuteSensor` reads the latch from an input device the caller names; it never searches `/dev/input` for one, and it never writes to the device, grabs it (`EVIOCGRAB`) or reads its event queue (the event source in the next section does). On Linux, `linux::EvdevOpener` opens the given path read-only and refuses anything that is not a character device before the first `ioctl`. On each attach the sensor checks that the device reports `EV_SW` (`EVIOCGBIT(0)`) and has `SW_MUTE_DEVICE` among its switches (`EVIOCGBIT(EV_SW)`). Each read then asks for the switch state with `EVIOCGSW`. The `ioctl` requests are computed from the kernel's `_IOC` encoding and tested against their known values (`EVIOCGSW(8)` = `0x8008451b`). The device sits behind two traits, `Opener` and `SwitchDevice`, so the tests drive the same logic with fakes.

Every way it can fail gives `Unknown`, which the gate treats as closed:

| Situation | Reading | Status |
|---|---|---|
| polarity not declared (the default, `--polarity unverified`) | `Unknown`, raw bit still reported | `polarity-unverified` |
| open fails (missing, permission, not a character device) | `Unknown` | `open-failed:<kind>` |
| no `EV_SW`, no `SW_MUTE_DEVICE`, capability query fails | `Unknown` | `no-switch-events`, `no-mute-switch`, `capability-failed:<kind>` |
| `EVIOCGSW` fails or returns too few bytes | `Unknown`, device dropped | `query-failed:<kind>`, `short-bitmap` |
| next read after any failure | opens and verifies again | |
| no read for 100 ms | the gate goes `stale` and forgets the hold | |

**Polarity.** Until a bench step has shown which value the line takes while muted (step 1 below), the polarity stays `unverified`, so the gate never opens on a real device. A declared polarity (`set-is-muted` or `set-is-unmuted`) is a flag for that test, not a default.

**State only, and what that misses.** `MuteSensor` asks for the current state on every read. A press and release between two readings leaves no trace in it, and the gate releases what was said in between: with readings up to 100 ms apart the probes heard up to 79.5 ms of audio captured while muted. Polling every 10 ms makes such a pulse short, but a stalled thread makes it long again. The event source closes that gap.

**Queue between threads.** If the sensor runs on its own thread, its readings reach the capture thread through `ReadingQueue`, which is bounded and keeps each reading's time. On overflow it drops the oldest readings and hands the consumer `Unknown`, with the time of the last one dropped, before the survivors. A swallowed `Muted` therefore still closes the gate and discards the retention, and the 250 ms hold starts again.

### Reading the events (`mute_events.rs`)

`MuteEvents` is the optional second source, for Linux on x86_64 and aarch64. It joins the event queue of the same input with the state, and returns timed readings for the same gate. Nothing starts it: the only caller is `micprobe mute --source events`, and the default stays `poll`.

**Two descriptors.** `linux::EvdevPairOpener` opens the path twice, read-only and non-blocking, the event descriptor first, and refuses the pair if the two are not the same device. One descriptor is not enough: `EVIOCGSW` removes the queued switch events of the client that asks (`evdev_handle_get_val` in Linux 6.12), so a state query would delete the very press it should confirm; a test shows that. The event descriptor is set to `CLOCK_MONOTONIC` with `EVIOCSCLOCKID`, the clock of the anchors; if that fails, the input is refused.

**One poll** stamps the time *T*, asks for the state, then drains the queue until it would block. It returns, in this order:

- `Muted` at the edge's own time for every edge to muted, also when the switch is back to unmuted by the time of the poll. The gate closes, discards the retention and starts a new hold;
- `Unknown` at *T* if there is any doubt (table below) or the polarity is unverified;
- `Muted` at *T* whenever the state says muted;
- `Unmuted` at *T* only if the state says so, the queue held no edge and there is no doubt. **An edge to unmuted never opens anything**: it gives status `changed`, and the next clean poll reports the state.

The gate then treats these as any other reading: age, anchor, 100 ms freshness and the full 250 ms hold all apply. Nothing in the event source can shorten them.

| Doubt | Status |
|---|---|
| the first poll after every open, since events before it are not known | `verifying` |
| `SYN_DROPPED`: the kernel's queue for this client overflowed | `events-lost` |
| more than 1024 events in one poll | `event-flood` |
| a read that ends inside an event (device dropped) or inside a packet | `partial-read` |
| the same edge twice, or a value other than 0 and 1 | `bad-sequence` |
| an edge from the future, before the previous edge, or from before the previous poll; a clock that runs backwards | `bad-timestamp` |
| the state disagrees with the last edge | `state-mismatch` |
| the read fails or ends, for example `ENODEV` after an unplug; `EVIOCGSW` fails (device dropped) | `read-failed:<kind>`, `query-failed:<kind>`, `short-bitmap` |
| open, capability check or clock fails | as in the table above, `clock-failed:<kind>` |

After any of them the source forgets what it knew. The next poll must be clean, after a reopen the one after the `verifying` poll, and the gate then waits its full 250 ms.

#### What is guaranteed, and what is not

Guaranteed by the logic, and tested on synthetic input: if the kernel delivers an edge to muted within `assumed_switch_latency` (70 ms) of the press, readings reach the gate in order, and the anchors are honest, no sample captured before that press and still in the retention, and none captured during the press, is released, however close together the two edges and however late the poll. A late poll makes the gate `stale` first.

Not guaranteed:

- **A press that gives no edge.** `gpio-keys` reports the line only after it has been still for the 50 ms debounce, so a pulse of the line shorter than 50 ms gives no event and never shows in the state. Neither source can see it, and its audio is released. Nor can software see a press the CPLD does not pass on.
- **The 70 ms.** An unmeasured assumption, of which the debounce alone takes 50 ms. The event's timestamp is the time the kernel reported the edge, not the time of the press. A slower path leaks exactly the excess.
- **Clock drift.** The gate counts frames at the nominal 96 kHz across the retention, the anchors count monotonic time. With the latency at its 70 ms limit a capture clock off by +500 ppm leaked 3 frames and +1000 ppm leaked 6 (0.06 ms); ±100 ppm and negative drift leaked none. Any latency shorter than 70 ms by the drift over the retention (at most 18 frames, 0.19 ms, at 1000 ppm) leaks nothing. The gate does not correct for drift.
- **The time line.** An anchor earlier than the truth by more than its `uncertainty_ns` leaks the difference. The gate cannot detect a constant error of that kind.
- **Events the kernel lost.** After an overflow or an unplug the edges themselves are gone. The gate closes when the loss is seen and discards the retention, but what was released before that stays released. The kernel also shows `SYN_DROPPED` only with the next complete packet.
- **The hardware.** The source has never read a real evdev device: this machine has no `/dev/input`. The kernel's behaviour is read from its source and imitated by the fake in the tests. The polarity is unverified, so on a device the source gives `Unknown` only.

### Diagnostic without audio

`micprobe mute --input /dev/input/eventN` prints the sensor's view of the switch: the device name, then for each sample the reading, the raw bit and the status, and finally the counts of opens and failures. With `--source events` each sample lists its readings in order, preceded by a line for every edge with its raw value and its age. The raw edges are shown with an unverified polarity too, which is what bench step 1 needs. It opens no PCM, captures and stores no audio, and changes nothing. On other systems it refuses to run.

## Tests on the host

`cargo test --locked --manifest-path tools/micprobe/Cargo.toml`: 121 tests, plus 8 that run only on Linux, all on synthetic signals or fakes (`synth.rs`: speech-shaped noise with a syllable envelope as playback, an echo path with a direct tap at 48/48/54 samples (TECHO5's 8/8/9 at 16 kHz) and three reflections of +4, +11 and +29 samples, a small cubic distortion, ch2 6 dB quieter, mic floor −60 dBFS, unwired −82 dBFS, 24-bit microphones left-aligned, near-end bursts with 0–6 samples between microphones, a 30 kHz tone, and injected dropouts, slot rotations and mute cuts). Also clean under `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings`.

| Area | What is checked |
|---|---|
| Layout, parsing, levels | UL9 roles and routes for both SKUs, the AK5704's reversed routes; `S32_LE` round trip and trailing bytes; RMS of a full-scale sine (−3.01 dB), zero, clipping, the low byte |
| Identification | idle is `unverifiable` (reference), playback is a `consistent` converter with a `live-unproven` reference on both SKUs (nothing in a capture makes the whole identification `consistent`), a slot rotation is a `mismatch` with its offset, a live unwired slot and one dead microphone are mismatches, all microphones silent is `unverifiable`, a wrong channel count is a mismatch |
| Synchronisation | the exact lag of each microphone at 96 kHz and within half a voice sample at 16 kHz; no confident lag between independent noises or on silence; an inverted reference is reported; a lag jump in a track is found in its window; the front end keeps the 8-sample lag at 16 kHz |
| Voice branch | gain within 0.1 dB at 0.1–6 kHz; ≥ 60 dB down at 9.5, 10, 12, 20, 30, 40 kHz; streaming in odd chunks equals one pass; the delay is a whole number of output samples; rates that are not a multiple of 16 kHz are refused |
| Wideband tap | a −50 dBFS 30 kHz tone reads −50 ± 0.5 dB on the tap and below −110 dBFS at its 2 kHz alias in the voice branch; the tap is the gated input bit for bit; a closed gate silences both branches |
| Continuity | clean captures show nothing; two dropouts while playing found to the frame, one at the end; leading zeros and a 50-frame gap are not dropouts; a converter-wide cut with silent references is `ambiguous-all-zero` and a mute cut is `mics-silent`, neither a dropout; a slot rotation is found at its block; missing frames |
| Mute | bitmap parsing, unknown as default; no reading or unknown keeps every microphone sample at zero; references untouched; opening after exactly 250 ms with output equal to the input one retention (170 ms) late; a mute closes at that frame and discards the retention; a stale reading closes at the reading's age, also when no reading arrives at all; a cut while unmuted gives `SuspectCut` and a new hold; 3 s of random readings (muted, unknown, unmuted, sometimes no refresh) release only samples that were captured, and stayed, under an open gate and an unmuted reading |
| Mute sensor | `ioctl` request encoding; `unverified` polarity gives `Unknown` whatever the bit says, and keeps a gate closed through a toggling switch; both declared polarities; inputs without `EV_SW`, without `SW_MUTE_DEVICE` or with a short bitmap are refused; open failures are `Unknown` and a later read recovers; a query error drops the device and the next read reopens it; a sensor error closes the gate at that frame and discards the retention, and reopening takes a new 250 ms hold; a sensor that stops answering makes the gate `stale`; a queue overflow puts `Unknown` before the survivors, and an overflow that swallowed a `Muted` still closes and retracts. Linux only: a missing path, a regular file and `/dev/null` (a character device without evdev `ioctl`s) are all `Unknown` |
| Alignment (`alignment.rs`) | against a direct convolution written in the test: the reference is never disturbed by a mute, every block gives equally many microphone and reference samples, and each released voice sample equals the reference 2720 samples earlier bit for bit, with blocks of 1, 5, 100, 512, 959, 960, 961, 1000, 1024 and 2048 frames, one 959-frame block among 960s, random blocks of 1 to 2900 frames with four mutes, mutes of 5 to 60 s, and an xrun or malformed block while open and while muted; after full-scale noise before and during a mute and 3 LSB after it, nothing above the 3 LSB bound is heard |
| Mute events (`mute_events.rs`) | a fake with the kernel's per-client queue (64 events, overflow, flush on `EVIOCGSW`): event layout and request numbers; both edges between two polls with their own times; an edge alone never gives `Unmuted`; a press that arrives between the state and the drain; each doubt of the table gives `Unknown`, closes an open gate, and opens it only after verification and 250 ms. 400 presses of 70 to 500 ms at the full 70 ms latency with an immediate release, so the two edges lie from 1 frame to 430 ms apart, all with the gate open: no leak, while polling leaks (negative control). 1500 random runs with jitter, stalls, lost events and disconnects: no leak, 1058 of them releasing audio from before the press. The limits above, each shown to leak: no edge, a slow press, drift, an early anchor. Linux only: the paths that are not evdev, the clock, and the drain and end of a real non-blocking socket |
| CLI | `synth | analyze` end to end, the default `unknown` releases nothing, dropout and trailing bytes on an AK5704 capture, the input limit, bad options; a truncated input exits 3 with `input=truncated` and `final=closed:fault`; the report's `analysis=pre-gate`, `reference_proof` and `mic_order=assumed` lines; `mute` needs an explicit input and valid options, reports `Unknown` with its status for a missing path and for `/dev/null` with either source (Linux), and refuses elsewhere |
| Review regressions (`review_regressions.rs`) | a stale gap with no calls resets the hold, and the first sample released afterwards was captured a full 250 ms after the fresh reading; with a 190 ms polling interval and random intervals and latencies up to the assumed 70 ms nothing captured after a press is released, beyond it the leak is shown; `Pipeline` releases no marked muted sample on the wideband or voice branch and zeroes both in closing blocks; a fault closes and needs a fresh reading and hold; inputs of 2, 3, 10, 100, 200, 960 and 4800 frames, playback of 100 to 9600 frames, a correlation with no sidelobes and independent noise never give a confident lag or an infinite ratio; a reference that is a microphone copy, a one-sample-late microphone, a single impulse or noise is not `consistent`; swapped microphones keep the same verdicts with the order `assumed`; mute-cut and converter-wide zeros are not dropouts and raise no slot event; a dead microphone is `slot_silent` and a `mismatch`, not a shift; a truncated input closes with `fault`; the gate is identical in blocks of 1, 480 and 960 frames; unmuted, muted, unknown, unmuted again and a 30 ms read outage over a 3 s playback capture give exactly the expected opens and closes, with their frames, reasons and retention |
| Time line, reference origin, partial cut (`timeline.rs`) | samples actually released, each marked with its capture time: polling at 10, 50 and 99 ms with a 70 ms switch latency and queue delays of 5, 10, 20 and 40 ms releases nothing captured after the press, also when the queue slows down just before it (with the gate closed by then, and separately with the gate open in all 396 runs), at 44.1 kHz, and in 900 random runs with jitter, backlog and lost frames (reported and not); stamping at delivery does leak; stale, out-of-order, future and pre-xrun readings, a missing, jumping, backward or uncertain anchor each close and need a new 250 ms; noisy copies of each microphone leading by 0–16 samples are never `echo_compatible`, and no reference is attributed to DL2; 600 ms of zeros on every choice of one or two microphones closes after 50 ms, releases nothing from the cut and needs a new hold; the rounding at seven rates; uneven, empty and missing channels are faults in `Gate`, `Pipeline` and `analyze` |

### CI

`.github/workflows/micprobe.yml` runs only when `tools/micprobe/`, the workflow itself or `.cargo/config.toml` change, so it adds nothing to other branches' runs and edits no shared workflow. Job `check`: `cargo fmt --check`, `clippy --locked --all-targets -D warnings` and `cargo test --locked` on Ubuntu (this is where the Linux-only tests run). Job `aarch64`: clippy for `aarch64-unknown-linux-musl`, a release build with the root config's `rust-lld`, and a check that the binary is a static aarch64 ELF.

## Proposed tests, not implemented

### Echo cancellation and double talk

The canceller itself is later work. With the reference in the same stream, WallView's delay estimator and realignment are not needed; a fixed bulk delay (the measured lag minus a margin) and its adaptive filter, residual echo suppressor and metrics are. Its tests, on synthetic material first (`synth::Rendered` already returns the echo and the near-end of each microphone separately, so the white-box metrics need no extra work), then on bench captures that are piped, never stored:

1. **Single talk:** speech-shaped playback, sweeps and two-tone signals from a cold start; ERLE on 250 ms segments in 300–7000 Hz where the echo is at least 15 dB above the floor, mean and 10th percentile, per band; convergence time to within 3 dB of the final ERLE.
2. **Double talk, white box:** near-end at NER −18, −12, −6, 0 and +6 dB; the canceller's gains applied to the near-end alone and to the echo alone give the near-end attenuation (targets from WallView: ≤ 3 dB at −18 dB, ≤ 1 dB at 0 dB), its distortion and the segmental SNR in and out.
3. **Never amplify:** no 250 ms segment of output more than 1 dB above the microphone, in total or in any band.
4. **Regression:** silence in gives the microphone out; near-end with a silent reference is not attenuated; a silent prefix does not change later ERLE by more than 0.2 dB; inputs scaled by 0, +6 and +18 dB, and microphone and reference scaled separately, give the same ERLE.
5. **Stream faults:** a dropout (all channels zero), an overrun restart and a slot rotation in the middle of playback; the canceller must not diverge, and a rotation must stop it (the reference would land on a microphone slot).
6. **Gate interplay:** the canceller runs after the gate; a mute must not leave adapted state that later releases echo of what was played while muted (reset or freeze on close).
7. **Distortion:** the MAX98396 limits of #26 are a ceiling; the echo path's nonlinearity at those levels needs its own sweep before any claim about two-tone cancellation (WallView: 0–8 dB linear on its speaker).
8. **Which microphone or mix:** ch2 hears the speaker 6 dB less (TECHO5); the AEC input choice (ch2, average, beam) is decided on bench captures, with a person speaking at 1 m and 3 m, not on replayed speech.

### Ultrasonic presence, later and optional

Passive first: the wideband tap and `micprobe`'s probes show whether anything above 20 kHz reaches the converter at all (the MEMS microphones' response there is unknown). An active detector would need a tone from the speaker; that is out of scope here, would be its own issue, and would need the playback conditions of #26 and Jakub. Its tests would be: the voice branch is bit-identical with the tap on and off; the tap shares the gate; a detector on the tap never sees audio the gate held back; CPU of the tap at 96 kHz × 3 channels.

## Before any device step

Nothing below has run. Each step is for the USB bench unit only, never `echo1`, needs its own `reviewer` pass, Jakub's go and the Echo lock, and stores no sound: the capture goes through a pipe into `micprobe analyze` and only its text report is kept.

1. Read-only: `cat /proc/asound/pcm`, `tinymix`-style list of the controls named above, `micprobe mute --input /dev/input/eventN --source events --samples 50` on the `gpio-keys` input (with the button untouched, then pressed by Jakub), so the raw bit sets the polarity, and `dmesg | grep -iE 'adcx140|ak5704|mt8519-afe'`. No PCM.
2. A RAM-only capture of a few seconds from UL9 with the six routes on, through the pipe, mute unmuted, nobody speaking, nothing playing: identification (expect `converter=consistent` and `unverifiable` for the reference and overall), levels, continuity.
3. The same with Jakub pressing mute during the capture: what a cut looks like in the data (`NonZeroWhileMuted` or a `digital-zero` microphone set), and the time from the switch event to the change in the data, which replaces the assumed 70 ms switch latency with a measured one and shows whether the hardware cut removes the signal at all.
4. Proving ch4/ch5 needs DL2 to run. #26 refuses `ETDM2_OUT` without `opendot,playback-enabled`, so this waits for its playback conditions; it does not change #26.

## Limits

- Every channel role on mainline is an assumption carried over from TECHO5's 5.4 measurements and echo64's source; OpenDot has measured only that the TLV320ADC5140 probes.
- The AK5704 layout is TECHO5's statement; no AK5704 unit has been seen.
- Synthetic data prove the tool's logic, not the hardware: the thresholds (12 dB quiet slot, 1 ms dropout, 50 ms suspect cut, 100 ms reading age, 70 ms switch latency, 250 ms hold, the confidence limits of the lag estimator) are engineering choices to be checked against the first bench reports.
- The synthetic capture is the same for both SKUs: `synth` writes every role into its UL9 slot, and only `--sku` tells `analyze` which layout to expect. The AK5704's reversed routes are tested in the layout, never with AK5704-like signals (its noise floor, its zero-fill behaviour or its start-up are unknown).
- `analyze` reads the capture before the gate; its statistics are not what the agent would pass on, and it must not become an audio path.
- Mic order is TECHO5's assumption for one unit; a capture cannot verify it.
- The leak-free guarantee holds only if the switch's state reaches user space within the assumed 70 ms and the anchors are not early by more than they admit; a slower path or an early anchor leaks the difference (the tests show it for the latency).
- The anchors are synthetic so far. Nothing here reads ALSA timestamps, and the jitter of real ones is unmeasured; if it exceeds 5 ms, the gate closes each time.
- The partial cut sees exact zeros only. A microphone stuck at another constant value, or one that carries only noise, does not close the gate. A microphone that is dead for good keeps it closed for good, on purpose.
- With `--source poll` a mute and unmute between two readings are not seen. With `--source events` they are, if the kernel reports the edges; a pulse of the line shorter than the 50 ms debounce is seen by neither.
- A dropout that the kernel does not zero-fill (an `arecord` restart, a lost period) leaves no trace in the samples; on the device that needs the ALSA status (`hw_ptr`, xrun count) next to the data, which this crate does not read yet. `--expect-frames` covers it only when the duration is known.
- The lag estimator needs broadband playback; on pure tones it can lock to the wrong period, and its peak-to-sidelobe threshold has only been tried on synthetic signals.
- `micprobe` holds the whole capture in memory: 23 MB of raw frames per 10 s, about 60 MB at its peak with the parsed and normalised copies, so bench checks stay short (a few seconds); it is not the streaming path the agent will need.
- The bulk delay of the echo path on OpenDot is unmeasured; 0.5 ms is TECHO5's figure under another kernel and other amplifier settings.
- The real `EVIOCGSW` and event paths have run only against a missing path, a regular file and `/dev/null`, never against an evdev device; the polarity is unverified, so on a device the gate stays closed until step 1 is done.
- The sensor runs in the calling thread; `ReadingQueue` is a plain struct that a threaded caller must put behind a lock. The agent will need its own wiring.
- The CI workflow first runs on this PR; its results are the Linux evidence.
