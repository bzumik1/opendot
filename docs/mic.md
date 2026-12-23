# Microphones

Part of #21 ("Hardware: Microphones: both SKUs"). This is the first part of the capture path for `cannoli`: what the UL9 capture should hold on the TLV320ADC5140 board (the bench unit and `echo1`) and on the AK5704 board, a host tool that checks a capture against that, and the tests that a future AEC and an optional ultrasonic presence detector need. The capture analysis is offline. A separate physical button check read input events without opening PCM, playing or recording audio. The tool lives apart from the agent (`agent/`) and from the audio output work (#26): `tools/micprobe/` is its own Cargo workspace, and this page is its only document.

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
| An idle read of 20 mixer controls on 21 December 2026 found the TI codec driver bound, the four `CHn_ASI_EN` switches off, `Digital CH1-4 Out Volume` at 201, `Analog CH1-4 Mic Gain Volume` at 0, and the routes `O26 I42` to `O29 I45`, `O30 I40`, `O31 I41`, `O04 I40` and `O05 I41` all off | Measured (OpenDot, read-only). Only these 20 controls were observed, the values could be cached, the PCM was closed before and after, and no audio was captured | [#1 comment](https://github.com/bzumik1/opendot/issues/1#issuecomment-7908369964), [#1 comment](https://github.com/bzumik1/opendot/issues/1#issuecomment-7908383357), [UL9 energy diagnostic](ul9-energy.md) |
| One trial session of about 1.2 s of the [UL9 energy diagnostic](ul9-energy.md#session-wrapper) on 21 December 2026, Linux 6.12.120-echo64, with the four microphone routes `O26 I42` to `O29 I45` and `CH1_ASI_EN` to `CH4_ASI_EN` on and the playback routes off. The Mute light was off, no button was pressed and nobody was asked to speak. All 124 settings passed before and after, the eight writes and the eight reverse writes were verified and the exit code was 0. The `rms` in S32 counts was 100986.366, 96862.496, 95805.110, 10696.547, 0 and 0 on channels 0 to 5, with 0, 0, 1, 3, 96000 and 96000 samples equal to zero and no clip | Measured (OpenDot), one session authorized by the owner. It shows no speech, no polarity, no timing and no readiness | [#1 comment](https://github.com/bzumik1/opendot/issues/1#issuecomment-7911258536), [UL9 energy diagnostic](ul9-energy.md#evidence) |
| Two Mute taps while the unit was idle on 21 December 2026, in the same boot as the first trial. The top light went off, on and off. Three quiet runs of 50 samples at 100 ms read a cached raw level that was constant at 0, 1 and 0 with no edge, and each tap raised the CPLD, mute and mute-state interrupt counts by 2 and left the Action and Volume counts unchanged. A trial of the four-route diagnostic after the first tap, with the unit muted, read all six channels as digital zero. A trial after the second tap read an `rms` of 68931.347, 65145.682, 64162.016, 10673.831, 0 and 0 counts on channels 0 to 5, with 1, 0, 1, 4, 96000 and 96000 samples equal to zero and no clip. Both trials ended with the settings restored and verified | Measured (OpenDot), owner present, no known stimulus. Reversible silence was seen once. ch3 was zero too, so the planned nonzero ch3 control failed and the cause stays inconclusive, including a stopped converter clock or power. It gives no polarity proof, no latency and no speech evidence | [#1 comment](https://github.com/bzumik1/opendot/issues/1#issuecomment-7912335073), [UL9 energy diagnostic](ul9-energy.md#evidence) |
| AK5704 board: the routes are reversed, `O26 I45`, `O27 I44`, `O28 I43`, `O29 I42`, so UL9 channels 0–2 are the same three microphones and channel 3 is the AK5704's unwired slot 0 | TECHO5 statement; no AK5704 unit at hand | `cannoliAKMControls`, `ak5704_cannoli.go` (chip controls: PLL clock mode, 32-bit, TDM128, ADC1A/1B/2A/2B on) |
| UL9 opened 6 channels at 96 kHz, `S32_LE`, samples left-aligned in 32 bits | Measured (TECHO5) | `cannoliMicChannels = 6`, `cannoliMicRate = 96000`, `micFull = 1 << 31` |
| ch0–ch2 are microphones (quiet room −57 to −60 dBFS RMS, speech −46 to −51); ch3 stays at about −80 dBFS whatever is said (unwired input) | Measured (TECHO5, 2026-11-21) | `device_cannoli.go` |
| ch0 front-right port (between Volume-Up and Mute), ch1 front-left (between Mute and Volume-Down, the corner of the L), ch2 rear-left (between Volume-Down and Action); the rear-right corner is the unpopulated MK3. Legs about 22.5 mm | Measured (TECHO5, 2026-11-23 and 2026-12-13) | `device_cannoli.go`, `geometry_cannoli.go` |
| `O30 I40` and `O31 I41` put DL2's two channels on UL9 channels 4 and 5: the digital playback before the MAX98396, on the microphones' own memory interface and clock | Measured (TECHO5, 2026-11-22) on 5.4; Source on mainline (`{"O30", "I40 Switch", "I40V"}`, `{"O31", "I41 Switch", "I41V"}` through the virtual DL source) | `cannoliStreamRef`, `cannoliRefControls`; `mt8519-afe-pcm.c` |
| The microphones hear the speaker 8 samples at 16 kHz (0.5 ms) after that reference, ch2 9 samples; same polarity; ch2 hears the speaker 6 dB less than ch0/ch1 | Measured (TECHO5, five runs) | `device_cannoli.go` |
| Mute state on mainline: CPLD line 4 as `gpio-keys` switch `SW_MUTE_DEVICE` (`0x0e`), active-low (`MUTE_STATE_L`). The kernel debounces it twice, 50 ms in `gpio-amzncpld` (the driver's default) and 50 ms in `gpio-keys` (see [The path of a press](#the-path-of-a-press-in-the-kernel)); the button is `KEY_MUTE` on CPLD line 3 | Source (DTS `mute_switch`, `mute_button`) | `mt8519-amazon-cannoli.dts` |
| The first two Mute presses produced switch values 1 then 0. The owner reported no visible red light in that run. | Measured (OpenDot), evdev and visual observation | [Two physical Mute presses](peripherals.md#two-physical-mute-presses) |
| In a later paired check the top Mute button light followed switch 0 → 1 → 0 (off → on → off). The ring stayed dark. | Measured (OpenDot), evdev, LP5036 cache and owner observation | [Mute and ring comparison](peripherals.md#comparing-mute-with-the-led-ring) |
| The switch reads 1 while muted | Assumption based on active-low wiring and TECHO5's reading on 5.4 | One bench trial read all-zero data in the state with the cached level 1 and the top light on (see the row on the two Mute taps). It does not verify polarity, because the cause of the silence is inconclusive |
| The latch cuts the microphones in hardware, before software sees the key | TECHO5 statement for the 5.4 driver (`HardwareActs`), not measured; the latency TECHO5 uses (500 ms) is marked there as unmeasured | `privacy/platform_donut.go` |
| What a cut looks like in the UL9 data (digital zero, the converter's noise floor, or nothing) | Partly known. All six channels were digital zero while the unit was muted in one trial, so the unwired ch3 did not stay at a noise floor. Whether the microphones were cut or the converter clock or power stopped is unknown | [UL9 energy diagnostic](ul9-energy.md#evidence) |
| Whether the MEMS microphones and the ADC pass anything above 20 kHz | Unknown | |
| The mainline AFE accepts a 6-channel UL9 open with the switches above, and no channel is shifted | Partly known. The open worked once with the four microphone routes on, see the trial row. A shift and the six-route case are unknown | [UL9 energy diagnostic](ul9-energy.md#evidence) |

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

`tools/micprobe/` is a standalone Rust crate (std only, edition 2024, its own `[workspace]`, so it is not a member of the root workspace). `.github/workflows/micprobe.yml` tests it on its own, see [CI](#ci). `voice-input` and the agent's `simulated-voice-input` and `ul9-input` features build it as a path dependency. It builds for the host and statically for `aarch64-unknown-linux-musl` (about 450 kB).

```
micprobe synth   --scenario idle|playback|double-talk|dropout|slot-shift|mute-cut|ultrasonic [--sku ...] [--seconds S]
micprobe analyze [--sku tlv320adc5140|ak5704] [--mute unknown|muted|unmuted] [--expect-frames N] [--max-seconds S]
micprobe mute    --input /dev/input/eventN [--polarity unverified|set-is-muted|set-is-unmuted] [--source poll|events] [--samples N] [--interval-ms M]
micprobe mute    --source events-once --input /dev/input/eventN [--samples N] [--interval-ms M]
micprobe mute    --source events-presses --input /dev/input/eventN
micprobe mute    --source direct --input /dev/input/eventN --cpld /sys/bus/i2c/devices/N-0008 [--samples N] [--interval-ms M]
```

`synth` writes a synthetic UL9 capture (raw `S32_LE`, 6 channels, 96 kHz) to stdout. `analyze` reads raw UL9 frames from stdin, keeps them in memory only (at most `--max-seconds`, default 10, hard limit 120), writes nothing to disk and prints statistics, never samples. Exit code 2 on a usage or input error; exit code 3 when the input ends in a partial frame (the report is still printed, with `input=truncated` and the gate forced closed, `final=closed:fault`). On the bench this would one day be a pipe, `arecord … | micprobe analyze`, with no file in between; that step is not taken here (see [Before any device step](#before-any-device-step)).

`mute` is read-only, opens no PCM and needs Linux on x86_64 or aarch64. `--source events-once`, `--source events-presses` and `--source direct` are bounded diagnostics ([events-once and events-presses](#diagnostic-without-audio), [direct](#direct-reading-of-the-mute-line-diagnostic)). `events-once` and `events-presses` take no polarity other than `unverified` and accept only `gpio-keys`. `events-presses` belongs to `mute` and is fixed at 300 samples every 100 ms, so it refuses `--samples`, `--interval-ms`, another `--source` and the other commands with a usage error. `direct` reports raw levels and takes no `--polarity`. It needs `--interval-ms` of at least 20, root and a kernel with `CONFIG_GPIO_AMZNCPLD_MUTE_DIAG`, and `--cpld` is accepted only with it. All three end with exit code 4 on an invalid or faulty run.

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
- **The microphones are late by a constant that the configuration sets.** The gate delays them by its retention (see [Time](#time-readings-against-the-audio)) and does not delay the references: voice microphone sample *n* + `Pipeline::reference_offset()` belongs to reference sample *n*, plus the echo's own lag. The canceller must delay the reference by that much, and must ask for the number, never keep a copy of it. `Policy` rounds the retention up to a whole number of voice samples, so the offset is exact. At 96 kHz it is 5602 voice samples (33 612 frames, 350 ms) with the synthetic profile's 250 ms, and 2721, 3201, 3281 and 6931 with 70, 100, 105 and 333 ms. It stays the same across mutes and restarts and changes only with `Policy`; `Pipeline::new` refuses a policy made for another sample rate than the layout's.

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
- **Gate**: the decision for the given `--mute` reading over the whole capture, frames released, final state and every event. The line `gate profile=synthetic latency_ms=250 retention_frames=33612 reference_offset=5602 proof=none` names the profile: `analyze` is a model over a recorded or synthetic capture and always uses the synthetic one.

## Mute

What is still missing before the microphone may open, the shortest check for it and the decision that remains are in [mute-evidence.md](mute-evidence.md).

OpenDot never writes the mute state, and this tool cannot. The gate reacts to readings only, and is built so that any doubt closes it.

### Two profiles

The gate has no default switch latency. A caller chooses one of two profiles (a third, `Policy::simulated`, is the live rules for tests; see below):

| | `Policy::live(rate, evidence)` | `Policy::synthetic(rate)` |
|---|---|---|
| For | microphones of a real device | tests, `synth` and `analyze`; never a live transfer |
| Polarity | must be declared in `Evidence`, from a bench measurement | the caller's readings are taken as given |
| Upper bound of the switch latency | must be given in `Evidence`, from a documented proof | 250 ms, a conservative margin, or another number with `synthetic_with_latency` |
| Reading of the hardware itself | an unbroken chain of `confirm_hardware(HardwareReading)`, `unmuted` and less than 100 ms apart, is needed all the time | not needed; a `muted` or `unknown` one still closes |
| Without them | closed for good (`switch-path-unproven`), or closed until it comes (`hardware-unconfirmed`) | |

**The live profile stays closed.** The Linux reader pins `Evidence::NONE` internally. Enabling release requires a measured polarity and a latency bound that holds by construction, including during driver faults. Observing a fast response in a trial cannot establish this bound. A caller cannot supply either value to the reader.

**Refusal comes first.** `HardwareSwitch::prepare` finds `VERIFIED` incomplete and returns `Unsupported` before any lookup, so neither the input path nor the CPLD path is opened. With evidence it would next refuse every board but the one the evidence was taken on ([one board variant](mute-evidence.md#one-board-variant)). `Ul9::open` in `voice-input` returns that error before it creates its capture pump, so no ALSA control or PCM is opened. Two existing tests pin this: `missing_evidence_is_refused_before_any_path_lookup` (`hardware/switch.rs`, empty paths) and `missing_mute_evidence_never_opens_alsa` (`voice-input/src/alsa/tests.rs`, cfg `opendot_ul9`, which requires that the fake ALSA saw no call). `opendot-agent serve-ul9` validates its arguments and loads the Noise key and the wake model first, then stops at `Ul9::open` with `UL9 unavailable`, before it binds the API.

**Hardware readings.** `HardwareSwitch::poll_into` in [hardware/switch.rs](../tools/micprobe/src/hardware/switch.rs) owns the direct CPLD sensor and the bound evdev pair. It polls both sources, checks driver health around the event poll and passes the event readings and a separate hardware confirmation to the UL9 pipeline. The hardware timestamp starts at the beginning of the direct transfer. The pipeline policy must match the reader's complete live policy. A mismatch faults the pipeline. Missing evidence always gives an unknown hardware reading. A failed clock check invalidates the reader. Construct a new reader after a latched failure.

The revocation callback must invalidate any audio already queued for consumers. It runs at most once per poll, including before the first hardware read when latency evidence is absent. A successful return only means the poll completed. Check the gate and the block result before releasing samples. The [UL9 reader](voice-input.md#physical-input-admission) uses this callback to invalidate its queue. The optional [UL9 agent](voice-input.md#dedicated-ul9-agent) requires this reader and cannot start without verified evidence. Only the reader can construct a `HardwareReading` outside unit tests. Diagnostic observations have no public conversion to that type.

**One observation, two uses.** `Observation::apply` is the only code outside the tests that calls `Pipeline::confirm_hardware`, and `poll_into` is the only caller of `apply`. `HardwareSwitch::diagnostic` returns the same `Observation` without applying it: `micprobe mute` prints it, and the UL9 reader uses its checked level to decide when to reopen the PCM after a mute. Neither confirms anything to a gate. With `Evidence::NONE`, `apply` gives the gate an `Unknown` hardware reading, and no `Ul9` can be opened to reach it, because `prepare` refuses first. Offline `synth` and `analyze` read no switch: `analyze` gives its gate nominal anchors and the `--mute` reading the caller supplies.

**`Policy::simulated(rate, evidence)`** applies every rule of the live profile to simulated readings, for tests and models only, like the synthetic profile. They come through `confirm_simulated(TimedReading)`. On a live gate that call confirms nothing: it closes the gate (`hardware-unconfirmed`). The type keeps data from the wrong source out; it does not stop somebody from choosing a simulated or synthetic policy for real microphones, so a program that opens a real capture must check `policy.profile`.

**The synthetic 250 ms is not a guarantee.** It is larger than the sum of the two debounces with room for rounding, I2C and scheduling, and that is all. The tests show that it leaks when the path is slower or loses an event.

### The path of a press in the kernel

Read from the sources of the Linux 6.12.120 tree the image is built from, with echo64's patches and this repository's device tree. The [two evdev observations](peripherals.md#two-physical-mute-presses) do not measure the individual driver delays. `gpio-amzncpld.c` in that tree is the same file as in `buildroot/board/cannoli/echo64/`.

1. **CPLD interrupt, 50 ms.** The interrupt handler (re)starts a delayed work with `sw_debounce_ms`. The `cpld@8` node has no `swdebounce-interval`, so the driver's default of 50 ms applies.
2. **I2C.** The work reads the interrupt status, then clears it with two writes that have a sleep of about 1 ms between them. While the status stays non-zero it repeats with sleeps of 50 to 60 ms.
3. **`gpio-keys`, another 50 ms.** The nested interrupt (re)starts a second delayed work with the `debounce-interval = <50>` of `mute_switch`. The CPLD's GPIO chip has no `set_config`, so this debounce is software too.
4. **I2C again.** That work reads the line over I2C and reports `SW_MUTE_DEVICE`.

What follows from it:

- **A clean press takes at least 100 ms**, plus rounding to jiffies (`CONFIG_HZ=250`: 50 ms becomes 52 ms, up to 56 ms), the transfers and the scheduler (`CONFIG_PREEMPT_NONE`). The earlier version of this tool assumed 70 ms for all of it; with that margin the simulated path leaked 30 ms at 100 ms and 35 ms at 105 ms.
- **There is no upper bound.** Every further interrupt restarts either debounce, so a bouncing or chattering line postpones the report for as long as it lasts. One I2C transfer may take 2 s before it times out, and is retried once.
- **A press can be lost for good.** If the status read fails, the work returns without a message; if the clear fails, it logs `failed to clear irq`; either way the interrupt is not handed on and not tried again. If the read in `gpio-keys` fails, it logs the error and reports nothing. Interrupts that arrive between the status read and the clear are dropped by the CPLD; the driver makes up for an empty status with an extra mute event, but only when its work runs again.
- **The switch state is a cache.** `EVIOCGSW` copies the input core's `dev->sw`, the last value that was reported. It never asks the hardware. After a lost event it keeps the old value, with no error, until some later event corrects it. Polling it faster, or joining it with the events, cannot find such a loss: both come from the same report.

### What closes the gate

| Reading | Gate |
|---|---|
| none yet | closed (`no-reading`) |
| `unknown` (no input device, ioctl failed, bitmap too short, queue overflow) | closed (`unknown`) |
| fault (truncated input, channels of different length or missing, or a caller's `fault()`) | closed (`fault`), reading and clock forgotten |
| the caller's `xrun()` | closed (`xrun`), reading and clock forgotten |
| no anchor, frames the anchor does not cover, an unclear, jumping or drifting anchor, one more than 100 ms beyond the end of its block, a reading from before the last discontinuity or more than 100 ms ahead of the audio | closed (`unsynced`) |
| the capture clock's rate is not yet known to be within 500 ppm, after the start and after every discontinuity | closed (`rate-unqualified`) |
| live profile without a declared polarity or a latency bound | closed (`switch-path-unproven`), whatever the readings say |
| live profile with no hardware reading, one older than 100 ms, or an `unknown` one | closed (`hardware-unconfirmed`), the hold is forgotten |
| live profile, a new `unmuted` hardware reading that may lie 100 ms or more after the previous one | closed at once (`hardware-unconfirmed`), the retention is discarded, the hold starts again |
| a hardware reading out of order, or one that cannot be placed on the audio | closed at once (`out-of-order`, `stale`, `unsynced`), the same |
| a simulated confirmation on the live profile | closed at once (`hardware-unconfirmed`) |
| a hardware reading `muted`, in either profile | closed at once (`muted`), the hold is forgotten |
| `unmuted` taken no later than a reading already seen | closed (`out-of-order`) |
| taken 100 ms or more before the current frame (less the rate error, 5 frames at 96 kHz), also across blocks with no new reading | closed (`stale`), the hold is forgotten |
| `muted` | closed at once (`muted`) |
| `unmuted` for less than 250 ms | closed (`settling`) |
| `unmuted`, but every microphone exactly zero for 50 ms | closed (`suspect-cut`), event `SuspectCut`, and the 250 ms hold starts again when data returns |
| `unmuted`, but one or two of the three microphones exactly zero for 50 ms | closed (`partial-cut`), event `PartialCut` with the number of silent microphones, and the 250 ms hold starts again when all of them have data |
| `unmuted` for 250 ms of fresh readings, data present, and nothing above applies | open |

Every close forgets when the switch was last unmuted, so after any of them the next fresh `unmuted` reading starts a full 250 ms hold; nothing from before the close counts towards it. The hold also runs while the clock qualifies, which is not a close. A `muted` reading closes the gate whatever its time says.

**Hardware readings must form a chain.** The age check alone is not enough: the newest reading can be young while the one before it is long gone. With 89 ms of capture delay and blocks of 10 ms, two confirmations 198 ms apart both looked young, the gate stayed open and 197 ms captured while muted went out. So each new reading is compared with the previous one before it replaces it, from the earliest frame the old one can mean to the latest frame the new one can mean. Uncertain anchors therefore shorten the accepted gap: with ±1 ms, 97 ms passes and 98 ms does not. The gate closes inside `confirm_hardware`, before another block is processed. Everything captured after the last good reading is still in the retention at that moment, because the retention is the accepted age plus the switch latency, so discarding it is enough.

### Time: readings against the audio

A reading that waits in a queue is older than it looks. Each reading is therefore a `TimedReading` with the monotonic time at which it was taken, `ReadingQueue` carries that time, and the gate has no way to accept a reading without one. Counting the age from delivery leaked 4, 9, 19 and 39 ms after the press at a 99 ms polling interval, a switch latency equal to the margin and queue delays of 5, 10, 20 and 40 ms; the tests keep that as a negative control.

The caller ties the two time lines together with an `Anchor` before each block: "frame `frame`, in the gate's own count (`gate.frames()`), was captured at `mono_ns`, give or take `uncertainty_ns`". What the gate assumes and does:

- **One clock.** The anchor and the readings use the same monotonic clock. The time of a reading is taken **before** the `ioctl` (`MuteSensor::read_timed`), so a slow read makes it older, never younger.
- **The anchor lies at or after the end of the block** it precedes. Frames it does not cover are not released (`unsynced`). One more than 100 ms beyond the end of the block closes the gate too.
- **An anchor may be late, never early.** If `mono_ns` is later than the real capture time, readings look older and the gate closes sooner. If it is earlier than the real time by more than `uncertainty_ns`, readings look younger and the gate can leak the excess. The gate cannot see a constant error of that kind, so the caller must take the time after the frames were captured (or the ALSA timestamp with its error).
- **Rounding, uncertainty and drift count against opening.** A reading lies *d* away from the anchor, give or take the anchor's uncertainty and 500 ppm of *d*. The age is measured from the earliest frame in that span and the hold from the latest one, never before the frame being processed.
- **Unclear synchronisation closes.** An anchor that disagrees with the previous one by more than 5 ms, runs backwards, or is uncertain by more than 5 ms closes the gate at once, discards the retention and forgets the reading. So do `xrun()` and `fault()`. After them only readings taken after the next anchor count.
- **Small errors add up and close too.** From the first anchor after a break the gate keeps the interval in which the true position can lie: each anchor narrows it by its own uncertainty (plus one frame for rounding), and the time between anchors widens it by 500 ppm. An anchor that leaves no common position closes the gate (`unsynced`) and starts over. So drift or losses that stay below 5 ms per step no longer pass by shifting the mapping: with exact anchors, 60 frames lost once or 2 to 4 frames lost in every block close it.
- **The rate must be qualified first.** Until the anchors since the last break show that the capture runs within 500 ppm of nominal, with their uncertainties counted against it, the gate stays closed (`rate-unqualified`). Exact anchors in blocks of 960 frames need 50 ms; anchors uncertain by ±1 ms about 4 s, by ±2 ms about 8 s, and again after every xrun or restart. At exactly 500 ppm and beyond it never qualifies, so it never opens.
- **What the qualification does not see.** It holds until the next break. A rate that changes afterwards is caught only once the anchors contradict the interval, which takes longer the more uncertain they are; until then readings are misplaced by at most what the interval allows.
- **Polling plus delivery must stay under 100 ms.** Otherwise the reading goes stale before the next one arrives and the gate does not open: a 99 ms interval with any of the queue delays above releases nothing at all. Poll every 10 ms.
- **Intervals round towards safety** at rates such as 44.1 kHz: the hold, the switch latency and the retention up, the accepted age, the sync error and the zero run down.

- **Retention.** Released audio is delayed by the retention = the oldest reading the gate accepts (100 ms) + the profile's switch latency, counted at a clock 500 ppm fast, rounded up to a whole voice sample. With the synthetic profile that is 9600 + 24 012 = 33 612 frames at 96 kHz, 350 ms. When the gate closes, everything still in the delay line is discarded, and while it is closed it feeds zeros. A sample is released only while the gate holds an `unmuted` reading taken less than 100 ms earlier, so that reading was taken more than the switch latency after the sample. **If** the switch's state reaches user space within that latency of the press, no sample captured after the press is released, whatever the polling interval and the queue delay, provided the switch is still muted when a reading looks at it or the event source (below) caught its edge. Beyond the latency it leaks the excess, which the tests show on purpose.
- **The retention is the price.** Speech reaches the voice branch 350 ms late with the synthetic profile. A shorter delay needs a proven shorter path, not a smaller number.
- **That the hardware cut removes the microphones' signal is not proven either**: it is TECHO5's description, and `NonZeroWhileMuted` and bench step 3 below exist to check it. Until it is, nothing else covers a press that the kernel reports late or not at all.
- **Readings.** The sensors below turn bit `SW_MUTE_DEVICE` of the cached state into a reading with the declared polarity; a missing or short bitmap is `Unknown`. `Unmuted` from them means "the last event the kernel reported said unmuted", nothing more.
- **`NonZeroWhileMuted`.** An event, not a failure: microphones not exactly zero for 50 ms while muted. Whether that is normal (the cut removes mic power but the ADC still digitises its own noise) or a cut that does not reach the data is the first thing to measure. The gate is closed either way.
- **References** pass untouched: they carry the playback, not the room.

### Reading the switch (`mute_sensor.rs`)

`MuteSensor` reads the kernel's cached state of the latch from an input device the caller names; it never searches `/dev/input` for one, and it never writes to the device, grabs it (`EVIOCGRAB`) or reads its event queue (the event source in the next section does). On Linux (x86_64 and aarch64), `evdev::EvdevOpener` opens the given path read-only and refuses anything that is not a character device before the first `ioctl`. On each attach the sensor checks that the device reports `EV_SW` (`EVIOCGBIT(0)`) and has `SW_MUTE_DEVICE` among its switches (`EVIOCGBIT(EV_SW)`). It also remembers the first input's name, physical path and ID (`EVIOCGNAME`, `EVIOCGPHYS`, `EVIOCGID`) and refuses any other input after a reopen, because event numbers can be given to another device. Each read then asks for the cached switch state with `EVIOCGSW`. The `ioctl` requests are computed from the kernel's `_IOC` encoding and tested against their known values (`EVIOCGSW(8)` = `0x8008451b`). The device sits behind two traits, `Opener` and `SwitchDevice`, so the tests drive the same logic with fakes; below them, every system call of the real device goes through the trait `evdev::Syscalls`, so the tests also drive the real `Evdev` and `EvdevPair` over a simulated kernel.

Every way it can fail gives `Unknown`, which the gate treats as closed:

| Situation | Reading | Status |
|---|---|---|
| polarity not declared (the default, `--polarity unverified`) | `Unknown`, raw bit still reported | `polarity-unverified` |
| open fails (missing, permission, not a character device; a FIFO is refused too, without waiting for its writer) | `Unknown` | `open-failed:<kind>` |
| no `EV_SW`, no `SW_MUTE_DEVICE`, capability query fails | `Unknown` | `no-switch-events`, `no-mute-switch`, `capability-failed:<kind>` |
| the identity cannot be read, or it is not the input seen first | `Unknown`; the sensor never accepts the other input | `identity-failed:<kind>`, `identity-changed` |
| `EVIOCGSW` fails or returns too few bytes | `Unknown`, device dropped | `query-failed:<kind>`, `short-bitmap` |
| next read after any failure | opens and verifies again | |
| no read for 100 ms | the gate goes `stale` and forgets the hold | |
| the kernel lost the event of a press | **the old value, with status `ok`**; not detectable here, only a hardware reading can contradict it | `ok` |

**Polarity.** Until a bench step has shown which value the line takes while muted (step 3 below), the polarity stays `unverified`, so the gate never opens on a real device. A declared polarity (`set-is-muted` or `set-is-unmuted`) is a flag for that test, not a default.

**State only, and what that misses.** `MuteSensor` asks for the cached state on every read. A press and release between two readings leaves no trace in it, and the gate releases what was said in between: with readings up to 100 ms apart the probes heard up to 79.5 ms of audio captured while muted. Polling every 10 ms makes such a pulse short, but a stalled thread makes it long again. The event source closes that gap.

**Queue between threads.** If the sensor runs on its own thread, its readings reach the capture thread through `ReadingQueue`, which is bounded and keeps each reading's time. On overflow it drops the oldest readings and hands the consumer `Unknown`, with the time of the last one dropped, before the survivors. A swallowed `Muted` therefore still closes the gate and discards the retention, and the 250 ms hold starts again.

### Reading the events (`mute_events.rs`)

`MuteEvents` is the optional second source, for Linux on x86_64 and aarch64. It joins the event queue of the same input with the state, and returns timed readings for the same gate. The diagnostic command selects it with `micprobe mute --source events`. The default remains `poll`. The voice input and `HardwareSwitch` also use its guarded poll.

**Two descriptors.** `evdev::EvdevPairOpener` opens the path twice, read-only and non-blocking, the event descriptor first, and refuses the pair if the two are not the same device node, or if their names, physical paths and IDs differ. One descriptor is not enough: `EVIOCGSW` removes the queued switch events of the client that asks (`evdev_handle_get_val` in Linux 6.12), so a state query would delete the very press it should confirm; a test shows that. The event descriptor is set to `CLOCK_MONOTONIC` with `EVIOCSCLOCKID`, the clock of the anchors; if that fails, the input is refused. The readings' *T* comes from the same `CLOCK_MONOTONIC`, so edges, readings and anchors share one clock.

**Mute key and switch.** The two [observed taps](peripherals.md#two-physical-mute-presses) each delivered key 113 around 64 ms before switch 14 changed. At attachment the state descriptor must return enough bytes from `EVIOCGKEY` to show that Mute is released. The separate event descriptor keeps its queued key events. A held key or an unreadable key bit prevents attachment. This query cannot detect a completed tap before the device was opened.

On the first read containing `KEY_MUTE`, the guarded reader revokes the active session before it asks the kernel for another batch. It reports `Unknown` while the key is held and on the poll containing its release. A valid tap has a press, one switch change and a release, with optional repeats while held. A switch may also change independently. A key never supplies a switch level or proves polarity. A release without the change, a duplicate press, an extra change during a press or a polling fault during a tap makes the sequence unreliable. The reader stays closed for its lifetime, even if the cached switch still says unmuted. This conservative rule can reject a physical tap if the key release arrives before the switch change. Neither the order nor a maximum delay is established for all boards.

After `SYN_DROPPED`, the press itself may have disappeared while the key remains held. The reader revokes audio before the next event read. After draining, it checks `EVIOCGKEY` on the separate state descriptor. A held key or an unreadable bit leaves the reader closed for its lifetime. A clear bit allows normal recovery only if there is no other evidence of an interrupted gesture. A whole tap lost before this query can still go undetected.

**One poll** stamps the time *T*, asks for the state, then drains the queue until it would block. It returns, in this order:

- `Muted` at the edge's own time for every edge to muted, also when the switch is back to unmuted by the time of the poll. The gate closes, discards the retention and starts a new hold;
- `Unknown` at *T* if there is any doubt (table below) or the polarity is unverified;
- `Muted` at *T* whenever the state says muted;
- `Unmuted` at *T* only if the state says so, the queue held no edge and there is no doubt. **An edge to unmuted never opens anything**: it gives status `changed`, and the next clean poll reports the state.

The gate then treats these as any other reading: age, anchor, 100 ms freshness and the full 250 ms hold all apply. Nothing in the event source can shorten them.

| Doubt | Status |
|---|---|
| held or unreadable Mute key at attachment | `query-failed:<kind>` |
| Mute key held or a valid key record in this poll | `changed` |
| invalid or incomplete tap ending without a switch change | `bad-sequence` |
| the first poll after every open, since events before it are not known | `verifying` |
| `SYN_DROPPED`: the kernel's queue for this client overflowed | `events-lost` |
| the poll reaches 1024 events before the queue is known to be empty | `event-flood` |
| a read that ends inside an event (device dropped) or inside a packet | `partial-read` |
| the same edge twice, or a value other than 0 and 1 | `bad-sequence` |
| an edge from the future, before the previous edge, or from before the previous poll; a clock that runs backwards | `bad-timestamp` |
| the cached state disagrees with the last edge (this finds an event lost between the kernel and the reader, not one the kernel never made) | `state-mismatch` |
| the read fails or ends, for example `ENODEV` after an unplug; `EVIOCGSW` fails (device dropped) | `read-failed:<kind>`, `query-failed:<kind>`, `short-bitmap` |
| open, capability check, identity or clock fails | as in the table above, `clock-failed:<kind>` |

The reader rejects a returned byte count larger than the supplied buffer. This applies to evdev queries, switch bitmaps and event reads. A malformed event read closes the descriptor pair and requires fresh verification. An invalid key snapshot during overflow recovery keeps the sequence unreliable across reopens. Tests inject these impossible counts at the device interface. No such response has been observed on the Echo.

The reader requests at most 64 events at a time and limits the final read to the remaining budget. A short first read can otherwise push the total above 1024. The flood test exercises all first read sizes from 1 to 64.

For recoverable faults the next poll must be clean. After reopening, a clean poll must follow the `verifying` poll. The gate then waits its full 250 ms. A failed key sequence remains latched across descriptor reopens.

#### What is guaranteed, and what is not

**No profile guarantees that a press of a real button keeps its audio back.** What the logic ensures, and the tests check on synthetic input, is conditional: if the kernel reports the edge to muted within the profile's switch latency of the press, readings reach the gate in order, and the anchors are honest, no sample captured before that press and still in the retention, and none captured during the press, is released, however close together the two edges and however late the poll. A late poll makes the gate `stale` first.

The first condition is not met by the kernel path above:

- **The latency has no bound.** Bounces restart the debounces and I2C can stall. With the synthetic 250 ms, simulated latencies of 100, 105, 106, 150, 200, 249 and 250 ms leaked nothing; 300, 400 and 600 ms leaked 50, 150 and 350 ms. A line that moves every 40 ms for 800 ms leaked more than 200 ms. The event's timestamp is the time the kernel reported the edge, not the time of the press.
- **A press that the kernel loses.** After one failed CPLD status read or one failed line read, a press of 700 ms left no trace: every status was `ok` and all 700 ms were released in the synthetic profile. No margin helps against that. In the live profile the hardware readings closed the gate and nothing leaked, in the simulation, where the press was longer than the interval between them.
- **A press that gives no edge.** A pulse of the line shorter than a debounce gives no event and never shows in the state. Software cannot see a press the CPLD does not pass on either.
- **A press between two hardware readings.** Hardware readings are samples too: a press that is lost by the kernel and over before the next one is not seen. The live profile accepts them less than 100 ms apart, so a press of up to almost 100 ms that the kernel also loses is released whole, and a test shows it (98 ms with readings 99 ms apart). The chain check does not change that: it bounds the unseen pulse, it does not exclude it. The source that will provide them must be latched or fast enough for the shortest press.

Other limits:

- **Clock drift** within 500 ppm is covered: the latency is counted for a fast clock and a reading's place is widened by the same rate. Drift up to 480 ppm leaked nothing at the full 250 ms, and at 500 ppm and beyond the gate never opened. A rate that changes after the qualification is the exception described under [Time](#time-readings-against-the-audio).
- **The time line.** An anchor earlier than the truth by more than its `uncertainty_ns` leaks the difference. The gate cannot detect a constant error of that kind.
- **Events the reader lost.** After an overflow or an unplug the edges themselves are gone. The gate closes when the loss is seen and discards the retention, but what was released before that stays released. The kernel also shows `SYN_DROPPED` only with the next complete packet.
- **The hardware.** The [ARM64 guest](voice-input.md#losing-a-linux-input-queue-during-generated-speech) uses real Linux evdev queues with a synthetic switch. Echo polarity remains unverified. A cached reading cannot confirm physical mute.

### Diagnostic without audio

`micprobe mute --input /dev/input/eventN` prints the sensor's view of the switch, headed `state=kernel-cache` because it is not a reading of the hardware: the device name, then for each sample the reading, the raw bit and the status, and finally the counts of opens and failures. With `--source events` each sample lists its readings in order, preceded by a line for every edge with its raw value and its age. The raw edges are shown with an unverified polarity too, which is what bench step 1 needs. It opens no PCM, captures and stores no audio, and writes nothing. If nobody else holds the input, opening it makes `gpio-keys` read its lines again and correct the cached state (see below). It needs Linux on x86_64 or aarch64 and refuses to run elsewhere.

The [bounded bench test](bench-supervise.md#mute-build) requires `--source events-once` for `quiet`. It accepts only unverified polarity and the name `gpio-keys`. It expects a known raw level and no edge on the initial verifying poll. Each subsequent poll must report unverified polarity and every edge must toggle the previous level, ending at the reported raw bit. This comparison includes the transition from sample zero to sample one. Any invalid poll ends the command with status 4 before another open or query. A clock syscall failure or reversal during a poll also ends the series with status 4. A press during verification or between the state query and event drain can invalidate a run even on working hardware. The footer counts successful pair opens and I/O failures. One pair consists of two nonblocking descriptors for the same node, one for events and one for cached state. A partial pair can fail with zero successful opens. A rejected sequence can have zero I/O failures. Check the exit status and the complete log together. Edge age measures elapsed time from the kernel event timestamp to polling. It cannot establish the delay from a physical press to that event. Any supervised run, `quiet` or `presses`, also needs both kernel snapshots for the log check (see [Checking the log](bench-supervise.md#checking-the-log)).

The `presses` mode uses `--source events-presses` instead. Its header adds `samples=300 interval_ms=100`, and the 300 samples and the 100 ms sleep between them are fixed. The sleep is a configured value and not a measured spacing. The name, polarity, open count, clock and per-poll rules of `events-once` apply. Samples 0 to 4 must be stable, the first being the verifying poll. This does not show that the key was idle throughout, because key activity from before the run can surface at the next poll. Exactly two groups of `changed` polls must follow, separated by at least one stable poll. All polls of a group together carry exactly one switch edge, and that edge toggles the previous level. A stable poll has status `polarity-unverified`, no edge and the previous level. The last `changed` poll is sample 296 or earlier, so at least three stable polls at the initial level end the run. A group without an edge or with two, a third group, an edge in a stable poll, any other status or a run that ends before the second group is complete ends the command with status 4. In the last case the probe prints the footer first. A press can race with the state query or the event drain, so status 4 is inconclusive. A pass does not establish the physical number of presses, their spacing, the polarity, any timing or a microphone cut-off. The host tests run on synthetic input and no press has been taken through `micprobe` on a unit.

### Direct reading of the mute line, diagnostic

**Can the driver read a fresh state without side effects?** On the kernel's side, yes. From the source of 6.12.120 and `gpio-amzncpld.c`, for both models (`cpld45575`, the only one in the device tree and the same node for both microphone SKUs, and `cpld45165`, which only the driver knows):

- The line is bit 5 (`mask_mute_state_l`) of register `0xF1` (`reg_mute_l`) in both models. Reading GPIO 4 is one SMBus byte read, with no cache and no register write. `gpio-keys` already makes this read on every mute event and when its input is opened, so the diagnostic adds no new kind of access.
- The interrupt status is another register (`0xF5`), cleared only by writes to `0xF4`. The read changes no GPIO direction, reset or power setting. The I2C controller switches its clocks for each transfer and resets itself after a failed one, as for any other access on that bus.
- There is one indirect effect. The CPLD drops interrupts that arrive between the driver's status read and its clear, so a transfer squeezed in there would widen that window. The patch keeps its read out of it with a mutex.

The source cannot show what the CPLD does inside on a read, whether bit 5 follows the circuit that really cuts the microphones, or which level means muted. The device tree's active-low flag only says that the switch value is the inverse of the raw level. Those are questions for the bench.

**The kernel part** is `buildroot/patches/linux/0003-gpio-amzncpld-add-mute-state-diagnostic.patch`. `CONFIG_GPIO_AMZNCPLD_MUTE_DIAG` is off by default. To enable it for an ARM64 development image, run `OPENDOT_MUTE_DIAG=1 tools/build-image.sh` with OpenDot U-Boot. Only `0` and `1` are accepted. You can also set `OPENDOT_UL9_BUTTON=1`. Use a separate `OPENDOT_OUT` or run `tools/build-image.sh linux-dirclean` before switching in either direction. The option installs no probe and starts no service. When on, the CPLD's I2C device has a root-only, read-only attribute `mute_diag`. Each read of it makes one transfer and returns

`v1 model=cpld45575 reg=0xf1 mask=0x20 raw=1 begin_ns=… end_ns=… seq=…`

with `CLOCK_MONOTONIC` before and after the transfer, or the transfer's own error. While the driver is inside the status-and-clear window it returns `EBUSY` at once. There is no user-space I2C, no register write and no claim on the GPIO line, which stays with `gpio-keys`.

Patch `0004-gpio-amzncpld-count-irq-failures.patch` adds `mute_irq_faults` under the same option. This root-only read-only attribute counts failed interrupt status reads and failed clear transactions since this CPLD driver instance was bound. It saturates at the unsigned 64-bit maximum. It uses the same trylock, returns `EBUSY` during the window and does no I²C transfer. Successful interrupts never clear it. A reboot or driver rebind loses the history. It cannot count undelivered interrupts, a GPIO read failure outside this transaction or a fault after the final observation.

Patch `0005-gpio-amzncpld-retain-mute-read-failure.patch` adds `mute_gpio_fault` under the same diagnostic option. A failed read of the mute state through the GPIO driver sets the flag to 1 until reboot or rebind. A later successful read can refresh the switch cache but cannot clear the flag. Only root can read it. Reading it takes no lock and sends no I²C traffic. Failures on other lines and direct diagnostic reads leave it unchanged. Neither diagnostic is enabled in the normal image.

Patch `0017-gpio-amzncpld-observe-mute-irq-windows.patch` adds `mute_irq_meta` on both CPLDs under the same option. The existing `mute_diag` v1 line and its sequence are unchanged. Only root can read the new file (0400). A read copies one snapshot under the same trylock, returns `EBUSY` on contention and issues no bus transfer. The line starts with `v1` and has these decimal fields in order.

| Field | Meaning |
| --- | --- |
| `generation` | Advances under the window lock before each F5 attempt, including unrelated interrupts, empty polls and failed reads |
| `begin_ns`, `end_ns` | CLOCK_MONOTONIC bounds around the latest F5 read and any attempted clear |
| `valid` | The F5 read succeeded |
| `button`, `delta` | F5 mute button bit 1 and mute state delta bit 0 as booleans, both zero on read failure |
| `ok` | Both the read and clear succeeded |
| `button_count`, `delta_count` | Separate counts of successful F5 reads with each bit set, including reads followed by a failed clear |
| `faults` | The existing cumulative IRQ fault count in the same snapshot |

All fields start at zero on bind. Probe schedules an initial clear, so the first snapshot can already include a window. Rebind or reboot resets the history. Generation and all counts saturate at the unsigned 64-bit maximum. Discard comparisons across resets, saturation or missing snapshots. An empty poll replaces the latest flags and times but preserves the counts. Repeated polls can see one held button several times. Coalescing can hide multiple presses. The synthetic event on empty status adds no bit observation.

An interrupt may already be pending before the worker takes the lock. A failed read leaves the bits unknown. A change after F5 and before acknowledgement can disappear during the clear. The worker sets F4 bit 0, sleeps and clears it. Each step reads, modifies and writes F4 under `i2c_lock`. Other F4 updates for software mute, ADC reset, direction or the 45575 external interrupt mask can run between steps and carry the sampled clear bit into another write. The window lock does not serialize those writers. A failed second step can leave clear asserted. This metadata observes no F4 value and cannot establish acknowledgement on the device, physical press time, state polarity, microphone cutoff or latency. It does not change `VERIFIED`.

For offline comparison, pipe exactly two complete `mute_irq_meta` lines in chronological order into `python3 -IB tools/mute-irq-check.py`. Establish the same boot, device and uninterrupted driver binding independently. The lines carry no identity. A rebind can reset the counters without an obvious decrease. Discard the pair if continuity is uncertain or either read failed.

Exit 0 means the two snapshots are identical. Exit 1 reports the number of intervening windows and observations of each bit. Exit 2 rejects malformed data, faults, saturation or inconsistent history. Every changed generation counts as activity even if both bit counts are unchanged. Identical snapshots can miss pending work. No result authorizes audio or proves a press count, polarity or timing.

**The user-space part** is `micprobe mute --source direct --input /dev/input/eventN --cpld /sys/bus/i2c/devices/N-0008`. For each sample it prints the raw level with its interval, sequence number and age, the evdev state, and a comparison. A read counts only if all of this holds; otherwise the sample has no state and names the fault:

| Check | Fault |
|---|---|
| the attribute is in sysfs, on an I2C device bound to `amzn_cpld`, of a known model, and the open file is still the one at that path | `not-sysfs`, `not-the-cpld`, `unknown-model`, `replaced` |
| the input's only `SW_MUTE_DEVICE` key is wired to line 4 of this CPLD in the device tree | `not-wired-to-input` |
| the CPLD and the wiring are the same after a reopen | `identity-changed` |
| the two descriptors of the input have the device number the wiring was checked for (13:65 is refused when 13:66 is opened, also if name, location and keys are equal), and the CPLD is still bound and wired as before; checked with both open, at every open | the evdev side counts as lost (`evdev_lost`) |
| the read succeeds | `busy`, `open-failed:errno-N`, `read-failed:errno-N` |
| the report has exactly the expected form, model, register and mask | `malformed`, `wrong-source` |
| its interval lies inside this very read, and its sequence number has grown, so an old report cannot pass as a new one | `not-from-this-read`, `bad-sequence` |
| the transfer took at most 20 ms and the reading is at most 100 ms old | `too-slow`, `stale` |

**A fresh state is not proof that nothing happened in between.** A valid read says what the bit was at one moment between `begin_ns` and `end_ns`. Two equal reads say nothing about the time between them, so `between=` is `changed`, `pulse-seen` (evdev reported an edge to the other state, clear of both reads) or `pulse-not-excluded`. There is no value for "no pulse", and the summary always ends with `absence_of_pulses=not-proven`. Reading faster shortens the gap and does not close it.

`compare=` is `agree`, `settling` (the two differ, but for less than 1 s), `mismatch` (longer), or says which side is missing. Only an unbroken difference grows into a mismatch. It starts again after a sample with no usable direct read (`busy` too), a stale one, a sample without evdev, any reported edge, and a gap of more than 500 ms between reads. Two separate differences are therefore never joined, and with an interval above 500 ms nothing can become a `mismatch`: such a run can only end in `settling`. A mismatch is evidence of a lost edge, not proof: the evdev path has no upper bound, so a chattering line can look the same. If the two sides keep changing faster than once a second, they may never leave `settling`.

**Opening the input can hide a loss.** When `micprobe` is the first to open it, `gpio-keys` reads its lines again and corrects the cache. An edge lost earlier is then invisible. To see one, either another process must already hold the input, or the loss must happen while `micprobe` runs.

**Driver health during each poll.** Direct mode reads both fault attributes before and after the evdev query and event drain. It checks the device identity around each attribute read and measures the age of the direct reading again after the second check. This includes the time spent checking the wiring. A clock error or a reversal within these checks ends the diagnostic with exit 4.

Each sample reports the worst observation in `health`. A reported failure gives `fault`, missing or invalid evidence gives `unknown`, and an IRQ counter read returning `EBUSY` gives `busy`. Only four valid zero values give `clear`. These checks do not read the bus. A raw comparison can still say `agree` when health is bad. The summary counts affected samples in `health_failures`, even if the last check succeeds. The only exception is a busy counter when the direct read was itself busy and no fault or unknown value was seen. That sample has no direct reading to compare. No sample supplies permission to open a microphone.

**Which level can be used.** The direct probe also prints `checked_raw` in evdev convention. Each run starts a new `SwitchGuard`. The first evdev verification, an edge (even a round trip), disagreement, a busy read or a reading at least 100 ms old gives `unknown`. Compare the CPLD bit after applying the device tree's active-low flag. A usable poll needs one reading timestamped between the end of the direct transfer and the final clock check. Its age is counted from the start of that transfer. A lost binding, invalid driver health, lost events, a direct error other than busy, replay or invalid clock order invalidates the guard for the rest of the run. The independent raw comparison is still logged for diagnosis.

Even when `checked_raw` is 0 or 1, the diagnostic runs with unverified polarity and its timed mute reading remains unknown. It never constructs hardware confirmation. A checked switch reading alone cannot open a live gate. No microphone, agent or device configuration changes are involved.

**Gate closure during observation.** An unknown or muted reading, rejected unmute or excessive gap between unmuted readings closes an open gate and clears its delay immediately, even before another audio frame arrives. The closure event names the first cause. A muted edge followed by an unknown state in the same poll records a muted closure and ends in the unknown state. The pipeline observes the closure count across both observation and processing and discards both audio branches for that block.

**When it exits with 0.** The last sample must be `agree`, and the whole run must have no fault, mismatch, pulse, stale read or loss of evdev. Only the very first sample may be without evdev, while the input is being verified. `busy` alone is not a fault, but a run that ends in `busy` or `settling` did not prove its end and exits 4. The summary also requires `health_failures=0` and `irq_faults=0` on the same bound device at the end of the run. A missing counter on an older kernel, a busy or invalid counter, or a lost binding gives `irq_faults=unknown` and exit 4. A nonzero count also gives exit 4, including a failure before the run. The separate `faults` field counts diagnostic read faults. Direct mode also requires `gpio_fault=0`. A previous mute GPIO failure gives `gpio_fault=1`. A missing or malformed value or lost binding gives `gpio_fault=unknown`. Both outcomes give exit 4. The two attributes are sampled separately. Success cannot exclude a later fault or a missing interrupt. The cache-only `events-once` mode reads neither attribute.

**Exit code 4 is a result, not a failed command.** A run in which a difference is made on purpose, or in which somebody presses quickly, is expected to exit 4. Judge it by its lines, never by the code alone, and never repeat it until it gives 0. Code 0 says nothing about pulses either.

**`pulse-seen` can be false.** The evdev time is when the kernel reported the edge, at least 100 ms after the press, and not when the line moved. If the line moved and came back before a read, and the report comes more than 20 ms after that read, the pulse is put into the next interval, where there was none. Treat it as "evdev reported an edge the reads do not show", not as the place of a pulse.

**`EBUSY` does not always mean the driver's window.** A second reader of `mute_diag` gets it as well, and so would an error `EBUSY` from the bus. Run one reader at a time.

**The lock covers only the interrupt clear.** `gpio_get` does not take it, so `gpio-keys`, or anyone who reads the GPIO, can still read the register inside the window. The patch keeps the diagnostic's read out of it, not every read.

**A timeout is not repeated.** `ETIMEDOUT` and every other I2C error goes out after one transfer, as `read-failed:errno-N`, and the next sample is the next attempt. A retry inside the driver would hide the error.

**Diagnostic isolation.** The CLI uses `HardwareSwitch::diagnostic` and prints the observation. It never feeds a pipeline and accepts no polarity override in direct mode. The library's separate `poll_into` operation acquires its own sample each time.

## Tests on the host

`cargo test --locked --manifest-path tools/micprobe/Cargo.toml` ran 242 tests (a historical count from before `events-presses`) on native x86_64 Linux, offline, with no `--target` or runner, and all passed: 7 in the library, 3 in the binary and 232 in the 20 files of `tests/` (`common.rs` has none), with none failed, ignored or filtered and no doctests. The total is the sum of the per-suite results the run printed, not a count of `#[test]` in the source. The aarch64 run below is separate and is not included. All tests use synthetic signals or fakes (`synth.rs`: speech-shaped noise with a syllable envelope as playback, an echo path with a direct tap at 48/48/54 samples (TECHO5's 8/8/9 at 16 kHz) and three reflections of +4, +11 and +29 samples, a small cubic distortion, ch2 6 dB quieter, mic floor −60 dBFS, unwired −82 dBFS, 24-bit microphones left-aligned, near-end bursts with 0–6 samples between microphones, a 30 kHz tone, and injected dropouts, slot rotations and mute cuts). Also clean under `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings`. The final run after `events-presses` passed 286 tests, as recorded in [Final verification](bench-supervise.md#final-verification-on-21-december-2026).

The 12 tests in `tests/cli.rs` (a historical count from before `events-presses`) start the built `micprobe` as a process. Cargo's own runner setting covers only the test binaries, so these tests take theirs from `MICPROBE_TEST_RUNNER`: a program that gets the path of `micprobe` as its first argument. Unset, they start `micprobe` directly. Nothing is skipped in either case, and a runner that does not run `micprobe` fails all of them. For aarch64 on an x86-64 host, without `binfmt_misc`:

```sh
cd tools/micprobe
CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUNNER=qemu-aarch64 MICPROBE_TEST_RUNNER=qemu-aarch64 \
  cargo test --locked --target aarch64-unknown-linux-musl
```

| Area | What is checked |
|---|---|
| Layout, parsing, levels | UL9 roles and routes for both SKUs, the AK5704's reversed routes; `S32_LE` round trip and trailing bytes; RMS of a full-scale sine (−3.01 dB), zero, clipping, the low byte |
| Identification | idle is `unverifiable` (reference), playback is a `consistent` converter with a `live-unproven` reference on both SKUs (nothing in a capture makes the whole identification `consistent`), a slot rotation is a `mismatch` with its offset, a live unwired slot and one dead microphone are mismatches, all microphones silent is `unverifiable`, a wrong channel count is a mismatch |
| Synchronisation | the exact lag of each microphone at 96 kHz and within half a voice sample at 16 kHz; no confident lag between independent noises or on silence; an inverted reference is reported; a lag jump in a track is found in its window; the front end keeps the 8-sample lag at 16 kHz |
| Voice branch | gain within 0.1 dB at 0.1–6 kHz; ≥ 60 dB down at 9.5, 10, 12, 20, 30, 40 kHz; streaming in odd chunks equals one pass; the delay is a whole number of output samples; rates that are not a multiple of 16 kHz are refused |
| Wideband tap | a −50 dBFS 30 kHz tone reads −50 ± 0.5 dB on the tap and below −110 dBFS at its 2 kHz alias in the voice branch; the tap is the gated input bit for bit; a closed gate silences both branches |
| Continuity | clean captures show nothing; two dropouts while playing found to the frame, one at the end; leading zeros and a 50-frame gap are not dropouts; a converter-wide cut with silent references is `ambiguous-all-zero` and a mute cut is `mics-silent`, neither a dropout; a slot rotation is found at its block; missing frames |
| Mute | bitmap parsing, unknown as default; no reading or unknown keeps every microphone sample at zero; references untouched; opening after exactly 250 ms with output equal to the input one retention late; a mute closes at that frame and discards the retention; a stale reading closes at the reading's age, also when no reading arrives at all; a cut while unmuted gives `SuspectCut` and a new hold; 3 s of random readings (muted, unknown, unmuted, sometimes no refresh) release only samples that were captured, and stayed, under an open gate and an unmuted reading |
| Mute sensor | `ioctl` request encoding; `unverified` polarity gives `Unknown` whatever the bit says, and keeps a gate closed through a toggling switch; both declared polarities; inputs without `EV_SW`, without `SW_MUTE_DEVICE` or with a short bitmap are refused; open failures are `Unknown` and a later read recovers; another input after a reopen is refused; a query error drops the device and the next read reopens it; a sensor error closes the gate at that frame and discards the retention, and reopening takes a new 250 ms hold; a sensor that stops answering makes the gate `stale`; a queue overflow puts `Unknown` before the survivors, and an overflow that swallowed a `Muted` still closes and retracts. Linux only: a missing path, a regular file, a FIFO without a writer (the open must not wait) and `/dev/null` (a character device without evdev `ioctl`s) are all `Unknown` |
| Alignment (`alignment.rs`) | against a direct convolution written in the test: the reference is never disturbed by a mute, every block gives equally many microphone and reference samples, and each released voice sample equals the reference `reference_offset()` samples earlier bit for bit, with blocks of 1, 5, 100, 512, 959, 960, 961, 1000, 1024 and 2048 frames, one 959-frame block among 960s, random blocks of 1 to 2900 frames with four mutes, mutes of 5 to 60 s, and an xrun or malformed block while open and while muted; after full-scale noise before and during a mute and 3 LSB after it, nothing above the 3 LSB bound is heard |
| Mute events (`mute_events.rs`) | a fake with the kernel's per-client queue (64 events, overflow, flush on `EVIOCGSW`): event layout and request numbers; both edges between two polls with their own times; an edge alone never gives `Unmuted`; a press that arrives between the state and the drain; each doubt of the table gives `Unknown`, closes an open gate, and opens it only after verification and 250 ms. 400 presses at the full synthetic latency (250 ms), longer than it by 1 frame to 430 ms, with an immediate release, so the two edges lie that far apart, all with the gate open: no leak, while polling leaks (negative control). 1500 random runs with jitter, stalls, lost events and disconnects: no leak, at least 700 of them with the gate open at the press. The limits above, each shown to leak: no edge, a slow press, an early anchor. Drift of 100 and 480 ppm either way does not leak, and 500 to 5000 ppm never opens. Linux only: the paths that are not evdev, the clock, and the drain and end of a real non-blocking socket |
| The real evdev path (`evdev_pair.rs`) | `EvdevPair`, `MuteEvents`, `ReadingQueue` and `Pipeline` as they are, over simulated `open`, `fstat`, `ioctl` and `read` with the kernel's rules (per-client queue, flush on `EVIOCGSW`, real-time clock until `EVIOCSCLOCKID`, `SYN_DROPPED`, `ENODEV`): two non-blocking descriptors, the clock set and the events read on one and the state asked on the other; both edges with their monotonic times; a press between the state and the drain; real-time stamps and a refused clock are never trusted; overflow; the same input accepted and another one refused after a reopen; two different inputs refused. With the two debounces and the bus modelled, the gate open at the press, worst of 10 block phases: a 70 ms margin leaks about 30, 35 and 80 ms at 100, 105 and 150 ms; 250 ms leaks nothing up to 250 ms and the excess beyond; a bouncing line and a lost transfer leak (shown as limits); the live rules close when the simulated hardware contradicts the stale cache, and when its readings stop |
| The chain of hardware readings (`hardware_gap.rs`, unit tests in `mute.rs`) | through a gate that is really open: 99 ms apart stays open, 100 and 101 ms closes inside the confirmation, with the whole retention retracted, a full new hold and no sample from before the reopening; ±1 ms of uncertainty counts against the gap; reversed, repeated, unplaceable, `unknown` and `muted` readings; a gap followed by good readings in the same batch. A press hidden in gaps of 100 to 200 ms behind queues up to 89 ms: no leak. The limit, shown to leak: a press between two readings 20, 60 and 99 ms apart. Simulated confirmations never open the live profile and close an open one |
| Profiles and clock (`profile.rs`) | the live rules never open without a polarity, a bound or hardware readings, and open with all three; a hardware reading that is muted, unknown, old, out of order or from before an xrun closes and restarts the hold; the retention and the reference offset follow the configured latency and rate, checked on the samples; a policy for another rate is refused; drift and repeated small losses below the 5 ms step close; uncertain anchors keep the gate closed until the rate is known; an anchor far ahead closes; the qualification time and its loss on a break |
| Direct reading (`cpld_direct.rs`, `cpld_sysfs.rs`) | a simulated CPLD for both models: the state is the one inside the interval; transfer errors arrive with their number; `EBUSY` costs no transfer and no reopen; a replayed report, a wrong register, mask, model or interval, and a sequence that does not grow are refused; latency before, in and after the transfer; another CPLD or wiring after a reopen is refused for good; failed opens and clocks. The comparison: a reported press settles and agrees, a lost edge becomes a mismatch only after 1 s, a pulse is seen only if evdev reported it and is otherwise `pulse-not-excluded`, a late report of a known change is not a pulse, doubtful events prove nothing. Identity and wiring over a directory tree shaped like sysfs |
| Diagnostic regressions (`diagnostic_regressions.rs`) | one agreement and 49 outages of evdev fail, as do a stale read, a loss in the middle and an end in `settling`; differences 2.999 s and 7.999 s apart are not joined over a lost side, a stale read, an edge or a gap; an unbroken one is still a `mismatch`; a late edge is a false `pulse-seen` (shown as a limit). `evdev_pair.rs` and `cpld_sysfs.rs`: another device number behind either descriptor, and a CPLD that is no longer the same, are refused at every open |
| CLI | `synth | analyze` end to end, the default `unknown` releases nothing, dropout and trailing bytes on an AK5704 capture, the input limit, bad options; a truncated input exits 3 with `input=truncated` and `final=closed:fault`; the report's `analysis=pre-gate`, `reference_proof` and `mic_order=assumed` lines; `mute` needs an explicit input and valid options, reports `Unknown` with its status for a missing path and for `/dev/null` with either source (Linux), and refuses elsewhere |
| Review regressions (`review_regressions.rs`) | a stale gap with no calls resets the hold, and the first sample released afterwards was captured a full 250 ms after the fresh reading; with a 190 ms polling interval and random intervals and latencies up to the synthetic margin nothing captured after a press is released, beyond it the leak is shown; `Pipeline` releases no marked muted sample on the wideband or voice branch and zeroes both in closing blocks; a fault closes and needs a fresh reading and hold; inputs of 2, 3, 10, 100, 200, 960 and 4800 frames, playback of 100 to 9600 frames, a correlation with no sidelobes and independent noise never give a confident lag or an infinite ratio; a reference that is a microphone copy, a one-sample-late microphone, a single impulse or noise is not `consistent`; swapped microphones keep the same verdicts with the order `assumed`; mute-cut and converter-wide zeros are not dropouts and raise no slot event; a dead microphone is `slot_silent` and a `mismatch`, not a shift; a truncated input closes with `fault`; the gate is identical in blocks of 1, 480 and 960 frames; unmuted, muted, unknown, unmuted again and a 30 ms read outage over a 3 s playback capture give exactly the expected opens and closes, with their frames, reasons and retention |
| Time line, reference origin, partial cut (`timeline.rs`) | samples actually released, each marked with its capture time: polling at 10, 50 and 99 ms with a switch latency equal to the synthetic margin and queue delays of 5, 10, 20 and 40 ms releases nothing captured after the press, also when the queue slows down just before it (with the gate closed by then, and separately with the gate open in all 396 runs), at 44.1 kHz, and in 900 random runs with jitter, backlog and lost frames (reported and not); stamping at delivery does leak; stale, out-of-order, future and pre-xrun readings, a missing, jumping, backward or uncertain anchor each close and need a new 250 ms; noisy copies of each microphone leading by 0–16 samples are never `echo_compatible`, and no reference is attributed to DL2; 600 ms of zeros on every choice of one or two microphones closes after 50 ms, releases nothing from the cut and needs a new hold; the rounding at seven rates; uneven, empty and missing channels are faults in `Gate`, `Pipeline` and `analyze` |

### The driver patch

Checked by hand. Only the UML run is also in CI (the `mute-driver` job, see [CI](#ci)); the compile check is not:

- `gpio-amzncpld.o` compiles for arm64 with the image's kernel configuration and `W=1` without warnings: unpatched, with the option off and with it on. The code of the first two is identical.
- `tools/micprobe/uml/` runs the patched driver, `gpio-keys`, evdev and the real `micprobe` in User Mode Linux built from the same 6.12.120 tree, against a simulated CPLD on a simulated I2C bus, for both models, with lock checking on. What it shows and where it stops is in "The driver against a simulated CPLD" below.
- In it, each read of `mute_diag` made exactly one read of `0xF1`. No process reading it or the input caused a register write. With 40 interrupts during about 500 reads, none fell into the status-and-clear window and 11 got `EBUSY`.
- A level change without an interrupt became a `mismatch` after 1 s and agreed again after the next interrupt. A pulse without an interrupt stayed `pulse-not-excluded`. `ENXIO`, `ETIMEDOUT` and `EIO` reached the output, a 30 ms transfer was `too-slow`, the wrong input was refused, an unprivileged reader was refused, and an open file returned `ENODEV` after an unbind.

That proves the software against a model written from the driver, not the CPLD's behaviour, the MediaTek I2C controller or real timing.

### The driver against a simulated CPLD

`tools/micprobe/uml/run.sh all` builds the tree Buildroot builds (echo64's patches, then `buildroot/patches/linux/`) for User Mode Linux, boots it and runs a guest that presses the simulated switch. It takes about two minutes after the first build, uses one CPU at `nice 19`, and runs in its own network namespace with no host device or file system. How to run it and what each file does is in `tools/micprobe/uml/README.md`; the output of the last run is `tools/micprobe/uml/evidence.txt`.

The simulator sorts every transfer by the kernel function that asked for it (the diagnostic, the driver's interrupt work and probe, `gpio-keys`, anything else), so the driver's own writes cannot hide a write by the diagnostic, and an unknown caller fails the run.

| Question | What the run shows, for both models |
| --- | --- |
| Does reading write? | One read is one transfer. Thousands of reads, errors and races included, made no write, and quiet reads left every register as it was; every write came from the driver's interrupt clear, two per window |
| A read while the driver clears the interrupt | `EBUSY` after no transfer, at each of three places in the window (after the status read, after the clear bit is set, after it is read back). A driver that comes during a read waits for it. `EBUSY` also goes to a second reader, with no window open |
| What the lock does not cover | `gpio_get`: opening the input reads the mute register inside the window. An `EBUSY` from the bus itself looks the same as the one from the lock |
| A lost edge | With no interrupt, or with a failed read in `gpio-keys`, the next direct reads differ from evdev until the next interrupt, and `micprobe` ends with code 4 |
| I2C errors 5, 6, 110, 121 | Passed on after one transfer, nothing repeated, and the next read works |
| A failed transfer inside the window | Each of the five: the press is lost, seen as a mismatch. After the 4th or 5th the clear bit stays at 1, see below |
| A short pulse between two reads | Not seen, with or without an interrupt, when it is shorter than the debounce; `absence_of_pulses=not-proven` is all `micprobe` says |
| Opening evdev | With no other holder the open makes `gpio-keys` read the line again and repairs the lost state, so `micprobe` as the only reader finds nothing wrong. With a holder the loss stays visible |

**A successful quiet run can report a stale level.** On 20 December 2026 the UML suite passed 96 checks with all eight modified drivers detected. On each model the simulator silently changed the active-low mute line from 1 to 0. With no holder, opening the input refreshed the cached switch bit to 1. With an existing holder, the cache stayed at 0 and no GPIO reads occurred. With no holder and two simulated I²C timeouts during open, the bit again stayed at 0 and the kernel logged two failed GPIO reads. All three probes exited 0 with 50 identical samples and no edge. A separate diagnostic read after each probe confirmed line 0. The virtual board has two GPIO inputs per chip, so these transfer counts do not predict the number of transfers on the Echo. The [supervised quiet check](bench-supervise.md#checking-the-log) requires the kernel log as well. A clean log cannot rule out a lost interrupt.

**The clear bit left at 1.** The driver sets bit 0 of the control register and then clears it. If the fourth or fifth transfer fails, it can remain set even though the level and cached state agree. The simulator tests both possible outcomes of the next press. If interrupts still arrive, the next acknowledgement can clear the bit. If they are masked, the next press can be lost. In both cases the direct probe now exits 4 even at rest. The counter detects the failed transaction, not the bit value. Retain the kernel log and stop after any fault.

The subsequent HP run with patch 0004 passed 98 checks. For each chip, the first five injected failures covered every transfer in the status and acknowledgement window. The status read failure produced no clear error message but raised the count to one. Four further failures exercised both stuck-bit models. The count reached nine independently on each chip. Reading the counter caused no transfer on the simulated bus.

With patch 0005, the HP simulation passed 106 checks. The mute flag was already set before the cache refresh. A failed volume read left the mute flag clear on both models. After a mute read failure, reopening refreshed the cache and all seven comparisons agreed. Direct mode still exited 4 on both models. The cpld45575 had zero interrupt faults at this point. On the cpld45165 the test injected interrupt faults first to check that they alone also prevent a pass. With diagnostics disabled, the x86-64 UML build produced identical driver instructions and relocations before and after 0005. Only the line number in the initcall symbol changed. These tests use simulated devices.

The Linux guest now runs 114 checks. Both models check metadata permissions, bus traffic, empty polls, unrelated interrupts and separate mute counts. The five injected transfer failures also check generation, validity and retained observations. On each CPLD model it sends six generated blocks through the live pipeline using both microphone layouts. It requires six revocations, silent voice and wideband outputs, one sensor open, six direct reads and zero writes during the check. Separate Rust tests use artificial timing evidence to exercise both polarities, active-low conversion, disagreement, a pulse, a busy read, event loss, driver faults and device replacement. In a separate negative control one health read returns an I/O error during a steady run. The two final attributes both read zero. Direct mode must still report one failed sample and exit 4.

**Is the test sensitive?** The suite tests fourteen deliberately broken drivers against both models, including the transient health error and one that discards both counts on an empty poll. Three target the mute GPIO specifically. One never sets the flag, one clears it after a successful read, and one reports a low level to `gpio-keys` on error. The last still sets the flag but hides the kernel error. The other nine cover unexpected writes, scheduling work, stale data, hidden diagnostic errors, waiting instead of returning `EBUSY`, missing locking, forgotten IRQ failures and removal of the driver's bogus event. The run fails if a change cannot be applied or if a required check passes on a broken driver.

**What it does not prove.** The CPLD model was written from the driver, so a wrong idea in the driver about the hardware is also in the model. Time is simulated, there is one CPU and no preemption, the interrupt is a simulated edge, and the architecture is x86_64.

### CI

[The micprobe workflow](../.github/workflows/micprobe.yml) runs on relevant pushes and pull requests and supports manual dispatch. The path filters are `tools/micprobe/**`, the workflow itself, `.cargo/config.toml`, `buildroot/patches/linux/**` (the local kernel patches) and `buildroot/board/cannoli/echo64/patches/mt8519-612/**` (echo64's patch overlay).

- `check` runs formatting, Clippy, native tests, patch checks and negative tests of the UML report verifier.
- `aarch64` runs Clippy, checks the static ARM64 executable and runs the tests under user-mode QEMU.
- `mute-driver` builds Linux 6.12.120 and runs the [simulated CPLD tests](../tools/micprobe/uml/README.md#continuous-integration) against the original and modified drivers, then verifies the logs with `uml/verify.py`. The workflow does not contact an Echo.

The UL9 reader and the agent's `ul9-*` features are not in this workflow. `voice-input.yml` builds them with `--cfg opendot_ul9`, runs Clippy and the `voice-input` tests against fake ALSA and the agent's `live_voice::` tests, and checks that the cfg cannot be combined with the simulation backend. It does not contact an Echo either.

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

Passive first: the wideband tap and `micprobe`'s probes show whether anything above 20 kHz reaches the converter at all (the MEMS microphones' response there is unknown). An active detector would need a tone from the speaker; that is out of scope here, would be its own issue, and would need the playback conditions of #26 and Jakub. [ultrasound-presence.md](ultrasound-presence.md) has a feasibility study, a detector tested on synthetic sound and a bench plan; it changes nothing here. Tests of the tap would be: the voice branch is bit-identical with the tap on and off; the tap shares the gate; a detector on the tap never sees audio the gate held back; CPU of the tap at 96 kHz × 3 channels.

## Before any device step

**Do not press any button or run either mute probe while the USB wires are attached.** The owner confirmed disconnection on 19 December 2026. This does not approve any button or microphone test. A separate trial needs owner approval and the Echo lock. Review access and recovery without USB before a separate trial.

The [passive inventory](https://github.com/bzumik1/opendot/issues/1#issuecomment-7864813638) confirmed UL9 registration and `gpio-keys`. It did not open an input or a PCM device. Each trial below is for the bench unit only, never `echo1`. It needs independent review, approval from the owner and the Echo lock. Any approved capture goes through a pipe into `micprobe analyze`. Keep only its text report.

The trial of 21 December 2026 ([evidence](ul9-energy.md#evidence)) was one separately authorized session of the standalone four-route diagnostic. It is not step 2 below, which turns on six routes and pipes the capture into `micprobe analyze`, and it approves no step here. The two mute trials of the same day were separate runs of the same four-route diagnostic. They are not step 3 below, which presses mute during a six-route capture piped into `micprobe analyze`, and they approve no step here. The wrapper does not retry. After a refusal, a failed or unconfirmed restore or a kernel log fault, stop and ask for a new review, a new approval and the Echo lock.

1. Check the [bounded test procedure](bench-supervise.md#mute-build) before opening `gpio-keys`. First open can refresh the cached state through CPLD reads. A press causes the driver to acknowledge the interrupt by writing to the CPLD. Stop at any new CPLD, input or I²C error. Two opposite edges can show that the reported state toggled and returned. They cannot establish polarity or prove that the microphones were cut. Mixer inspection and PCM capture require separate reviews.
   The direct-reading procedure below is deferred. Do not combine physical button presses with USB RAM boot. It needs a separately reviewed way to start and recover a kernel built with `CONFIG_GPIO_AMZNCPLD_MUTE_DIAG=y` without attached wires. Stop at the first fault other than `busy` and preserve any mismatch or pulse as a finding.
   1. `uname -r`, then find the device by `cat /sys/bus/i2c/devices/*/name` (`cpld45575`) and the input by its name. Note which processes hold the input (`ls -l /proc/*/fd`).
   2. **Start one permanent holder of the input** before anything else is measured, and keep it until the last series ends: `sleep 86400 < /dev/input/eventN &`. It reads nothing and grabs nothing. Without it, each `micprobe` that opens the input as the only reader makes `gpio-keys` read the line and repair a lost state, so the series with the diagnostic and the one without would differ for that reason alone. Check the holder's PID before and after each series; if it is gone, the series does not count and the comparison starts again.
   3. Press mute once with the holder running, so that the cached state starts from a real event. Write down the starting state.
   4. **Series A, diagnostic off:** `--source events`, `--interval-ms 100`, ten slow presses of mute (one every 2 s), then ten of each other button seen in evdev. Note the CPLD's count in `/proc/interrupts` before and after, and the `dmesg` lines of both drivers.
   5. **Quiet check:** `micprobe mute --source direct … --samples 100 --interval-ms 100`, untouched. Expect one raw level, exit code 0, and no growth of the interrupt count. If the count grows or a line changes, the read has a side effect in the CPLD, and the test ends.
   6. **Series B, diagnostic on:** the same presses as in A, with the same holder, pace and kernel, while `--source direct` runs. Then A once more, so that a drift is not taken for an effect.
   7. **Expected counts.** The switch is a latch, so one press is one change of level and one evdev edge: ten slow presses are ten edges, ten changes of the raw level, alternating, and the state at the end is the one at the start. Each other button gives a press and a release, twenty edges for ten presses. Jakub counts the presses aloud; the count from the person is the reference, not the one from evdev. A missing or extra edge in any series is written down with its series. One that appears only with the diagnostic on ends the test.
   8. Which level means muted is settled only by step 3 below, from the microphones' data. A mute light, if one is lit, is a hint at most: what drives it on this system has not been checked.
   9. Twenty presses at `--interval-ms 20`, slow ones and quick double ones. A double press faster than the debounces may give two edges, one or none, so there is no expected count here, and exit code 4 is expected. Record the longest `settling` and every `mismatch` and `pulse-seen`. These are typical values, never a bound.

   **After `failed to clear irq`, or any error from the CPLD driver, the diagnostic ends there.** Stop `micprobe`, save the `dmesg` lines, and do not try to repair the hardware's state: no write to the CPLD, no unbind and bind, no more presses to "clear" it. The clear bit may be left at 1, and `micprobe` cannot see that (see "The driver against a simulated CPLD"). The way back is the power cut.
2. A RAM-only capture of a few seconds from UL9 with the six routes on, through the pipe, mute unmuted, nobody speaking, nothing playing: identification (expect `converter=consistent` and `unverifiable` for the reference and overall), levels, continuity.
3. The same with Jakub pressing mute during the capture: what a cut looks like in the data (`NonZeroWhileMuted` or a `digital-zero` microphone set), whether the hardware cut removes the signal at all, and the time from the change in the data to the switch event. That gives typical latencies, quick double presses included; it does not give an upper bound, so it cannot open the live profile by itself. The `dmesg` lines of the CPLD and `gpio-keys` drivers are read in the same step, for failed transfers.
4. Proving ch4/ch5 needs DL2 to run. #26 refuses `ETDM2_OUT` without `opendot,playback-enabled`, so this waits for its playback conditions; it does not change #26.
5. Before any live transfer, a design of its own with its own review: a reading of the latch that does not come from the input core's cache (the direct diagnostic is a candidate once step 1 has passed, not more), an answer to pulses between its readings, and a switch path whose worst case is bounded by construction and reports its errors. The debounce stays as it is until then.

## Limits

- Every channel role on mainline is an assumption carried over from TECHO5's 5.4 measurements and echo64's source; OpenDot has measured only that the TLV320ADC5140 probes.
- The AK5704 layout is TECHO5's statement; no AK5704 unit has been seen.
- Synthetic data prove the tool's logic, not the hardware: the thresholds (12 dB quiet slot, 1 ms dropout, 50 ms suspect cut, 100 ms reading age, 250 ms synthetic switch latency, 500 ppm clock error, 250 ms hold, the confidence limits of the lag estimator) are engineering choices to be checked against the first bench reports.
- The synthetic capture is the same for both SKUs: `synth` writes every role into its UL9 slot, and only `--sku` tells `analyze` which layout to expect. The AK5704's reversed routes are tested in the layout, never with AK5704-like signals (its noise floor, its zero-fill behaviour or its start-up are unknown).
- `analyze` reads the capture before the gate; its statistics are not what the agent would pass on, and it must not become an audio path.
- Mic order is TECHO5's assumption for one unit; a capture cannot verify it.
- Nothing is leak-free on a real device today, and the live profile therefore stays closed. The conditional property of the gate holds only if the kernel reports the press within the profile's switch latency and the anchors are not early by more than they admit; the kernel path has no upper bound and can lose a press, and a slower path or an early anchor leaks the difference.
- Anchors come from two separate places, and neither has met a real UL9 capture. The offline CLI (`analyze`) and the library tests use nominal anchors on synthetic or recorded frames, and `micprobe` itself reads no ALSA timestamp. The reader in `voice-input` does: it takes the end of each period from the ALSA status timestamps with an uncertainty, but only against fake ALSA and the ARM64 guest's Loopback card (see [the timed checks](voice-input.md#six-channel-capture-and-encrypted-voice-in-arm64-qemu)), and the live profile's refusal keeps it from ever opening the UL9 PCM. The jitter of real UL9 timestamps is unmeasured; above 5 ms the gate closes each time, and at a few milliseconds it stays closed for seconds after every start and xrun until the rate is qualified.
- No hardware reading has reached a gate on a real device. `HardwareSwitch::poll_into` is wired to `confirm_hardware` through `Observation::apply` and is called by the UL9 reader, but with `Evidence::NONE` the reader is refused before it can poll (see [Two profiles](#two-profiles)). The tests that do call it use unit-test readings or the simulated CPLD driver in the UML guest. The CLI's direct diagnostic never confirms anything. It has never read a real CPLD: the kernel option is off in the image, and the one run on a unit used `events-once`. It shows the register, not the circuit that cuts the microphones, it cannot exclude a pulse between two reads, and a diagnostic read can delay the driver's own work by one transfer (up to the I2C timeout), like any other traffic on that bus. The 20 ms, 100 ms and 1 s limits are engineering choices, not measurements.
- The partial cut sees exact zeros only. A microphone stuck at another constant value, or one that carries only noise, does not close the gate. A microphone that is dead for good keeps it closed for good, on purpose.
- With `--source poll` a mute and unmute between two readings are not seen. With `--source events` they are, if the kernel reports the edges; a pulse shorter than a debounce and a press lost to a failed I2C transfer are seen by neither.
- A dropout that the kernel does not zero-fill (an `arecord` restart, a lost period) leaves no trace in the samples; on the device that needs the ALSA status next to the data. `micprobe` does not read it. The `voice-input` reader does (state, available frames, timestamps and pointer history, with an overrun reported as an xrun), but only against fake ALSA and the Loopback card. `--expect-frames` covers it only when the duration is known.
- The lag estimator needs broadband playback; on pure tones it can lock to the wrong period, and its peak-to-sidelobe threshold has only been tried on synthetic signals.
- `micprobe` holds the whole capture in memory: 23 MB of raw frames per 10 s, about 60 MB at its peak with the parsed and normalised copies, so bench checks stay short (a few seconds). `analyze` is not a streaming path; the block-by-block `split::Pipeline` behind the `voice-input` reader is.
- The bulk delay of the echo path on OpenDot is unmeasured; 0.5 ms is TECHO5's figure under another kernel and other amplifier settings.
- The evidence for the real `EVIOCGSW` and event paths comes in three kinds that must not be mixed:
  - One quiet run on the bench unit (20 December 2026, `--source events-once`, 50 samples at 100 ms) read raw 0 every time with no edge. It shows a cached level only, with polarity unverified ([passive observation](bench-supervise.md#passive-observation-on-20-december-2026)). The kernel listed a `kbd` handler for the input, which can already hold it open, so the open may not have refreshed the cache. Before that run, `micprobe` had touched only a missing path, a regular file and `/dev/null`.
  - The physical Mute presses and the paired button and ring check (rows above, [peripherals.md](peripherals.md#two-physical-mute-presses)) are separate tap observations. They show the key, switch and timing of real taps. No press has been taken through `micprobe`'s sensor, event reader or gate, and that includes `events-presses`. Before 21 December 2026 the only `micprobe` run on a unit was the quiet one. The three quiet runs of the mute trials on that day ([evidence](ul9-energy.md#evidence)) were of the same kind and read a level that was constant in each run with no edge, so they saw the state after each press and no press itself.
  - Everything else runs over a simulated kernel or driver written from the source: the pair of descriptors, `SYN_DROPPED`, `ENODEV`, the direct CPLD read, the live pipeline, the host fakes, the UML CPLD and the ARM64 guest with a synthetic switch, which includes the `events-presses` checks in [Tests](bench-supervise.md#intermediate-arm64-evdev-check) and [Final verification](bench-supervise.md#final-verification-on-21-december-2026). These cannot show real timing or the CPLD's behaviour.

  The polarity is unverified, so on a device the gate stays closed.
- `MuteSensor` runs in the calling thread, and `ReadingQueue` is a plain struct that a threaded caller must put behind a lock; the UL9 reader and the agent do not use it. The UL9 reader polls `HardwareSwitch` in its capture loop and revokes the tap through a callback, and `opendot-agent serve-ul9` wires it, but that command cannot start without verified evidence.
- The Linux evidence in CI is the `micprobe.yml` workflow and, for the UL9 reader and the agent's `ul9-*` features, `voice-input.yml`. Neither contacts an Echo, and neither can establish polarity, microphone cut-off or a latency bound.
