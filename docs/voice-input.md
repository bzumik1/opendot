# From the microphone pipeline to the voice satellite

The crate `voice-input/` connects micprobe's `Pipeline` for the UL9 layout (6 channels, 96 kHz, [mic.md](mic.md)) to the agent's Assist satellite (16 kHz mono PCM over Noise, [voice-satellite.md](voice-satellite.md)). **Everything here runs on generated frames and a simulated mute switch. Nothing opens a microphone or an input device, and no result below says anything about the Echo's hardware.**

## What is built

| Part | Where | In the default agent |
|---|---|---|
| Adapter: `Input` (capture side), `Tap` and `Session` (voice side) | `voice-input/src/input.rs`, `tap.rs` | no |
| Deterministic frames and simulated evdev switch, feature `simulation` | `voice-input/src/simulation.rs` | no |
| `--voice simulated-ul9`, feature `simulated-voice-input` | `agent/src/voice_input.rs` | no |
| `AudioSource::read` can answer *pending* and *lost*; a source can refuse a start | `agent/src/voice.rs` | yes, unused by `synthetic` |

The default build still accepts `--voice synthetic` only. There is no option, in any build, that reaches a real device: a hardware source would need its own `Opener` for the switch and its own capture loop, and neither exists in the agent.

| Value (feature build only) | Meaning |
|---|---|
| `simulated-ul9` | synthetic profile that assumes a switch latency of 110 ms |
| `simulated-ul9:MS` | the same with another assumed latency, 0–1000 ms |
| `simulated-ul9:unverified` | polarity unknown: never opens |

The console takes `start FRAMES`, `stop`, `status` and the simulated events `press LATENCY_MS`, `release`, `pulse MS`, `xrun`, `gap`, `clock`, `events`, `unplug` and `stall`. It has no `mute off`: only the gate can unmute.

## Rules

- **Verified events, not polling.** `Input` builds `MuteEvents` itself and has no method that takes a reading, so a `MuteSensor` that only polls cannot drive it.
- **One microphone, no references.** One of the three microphones is selected by number; a reference channel cannot be selected. The other channels are dropped inside the adapter. There is no mix and no gain.
- **Closed by default.** Unknown or unverified polarity, a lost or failed switch, lost events, a press, a pulse, an xrun, a gap, a bad or future timestamp, a malformed block, a full queue or a stalled capture closes the input. Closing overwrites and drops the queue and ends the session for good.
- **Opening** needs the gate's 250 ms of verified unmuted state again, and then a new explicit `start`.
- **The end of any run** (stop, end of the audio, the client heard enough, disconnect) also empties the retention and starts a new 250 ms hold. Home Assistant's answer is not aborted by it.
- **Only audio captured after `start`.** The block in progress at `start`, the retention and the filter's history are skipped.

### The policy is given, not assumed

`Input::ul9` takes micprobe's `Policy` from the caller and has no default. The retention, the number of samples skipped after a start ((retention + 240 filter frames) / 6, rounded up) and the stall limit (the oldest accepted reading) are computed from it. A policy is refused if its hold is below 250 ms, if it tolerates older readings, larger clock errors or longer zero runs than micprobe's own, or if its rate is not 96 kHz.

micprobe's own 70 ms for the switch is an assumption. Another agent working on micprobe reports that it does not hold for the hardware: two delays of 50 ms and an I²C transfer come before the event. That was not checked here and micprobe is not changed here. The simulation uses 110 ms so that 100 and 105 ms can be tested inside the bound. **110 ms is a test profile, not a measured or recommended value.**

## What is guaranteed, and from when

Let *L* be the real time from the press to the kernel's report, *A* the assumed latency. If *L* ≤ *A* and the timestamps are honest, no sample that contains anything captured after the press reaches the socket, now or after the next opening. If *L* > *A*, at most *L* − *A* − 100 ms of it can leave.

Audio captured **before** the press is another matter:

- Frames already handed to the socket cannot be recalled. They may arrive at the client after the press.
- Until the switch reports, the agent does not know of the press and goes on sending older audio out of the retention. The table counts these samples as "sent after the press".
- Once the input closes, everything unsent is dropped.

## Verification

`tools/ha-voice-input-check.py` runs the agent on loopback and connects the real aioesphomeapi with Noise. It has its own Python implementation of the frames and the filter, finds the only capture frame at which the received audio fits, and compares **every** sample. From that it knows the newest capture frame in every sample. Blocks are irregular, 1 to 1500 frames.

Each press checks that audio had reached the client before it, that nothing captured after it arrives, that the release alone sends nothing, and that a new `start` sends only audio captured after that start. A switch slower than assumed (300 ms) is the negative control: the leak must be found.

One run, aarch64 release build under QEMU, aioesphomeapi 46.34.0:

| Assumed | Switch reports after | Samples sent before / after the press | Captured after the press | Newest sample relative to the press |
|---|---|---|---|---|
| 110 ms | 105 ms | 15360 / 1536 | 0 | 140.6 ms before |
| 110 ms | 0 ms | 5632 / 0 | 0 | 246.3 ms before |
| 110 ms | 100 ms | 8704 / 1536 | 0 | 128.1 ms before |
| 110 ms | 70 ms | 6144 / 1024 | 0 | 167.4 ms before |
| 110 ms | 110 ms | 6144 / 1536 | 0 | 134.8 ms before |
| 110 ms | 300 ms | 6144 / 5120 | 1237 | 77.3 ms **after** |
| 150 ms | 150 ms | 6144 / 2560 | 0 | 121.5 ms before |

`cargo test -p voice-input --features simulation` covers the same without a network, with a clock the test controls: 60 seeds with presses at any point of a block and latencies of 100, 105, 110 ms and random ones up to 110; profiles of 0, 70, 105, 110 and 150 ms, each with a press at its exact bound; eleven kinds of doubt; polarity; overflow; stall; a start inside a block; channel selection.

Results on 2026-12-19 (Ubuntu 24.04 container, Rust 1.100.0, Python 3.13.18, QEMU 8.2.2):

| Check | Build | aioesphomeapi | Result |
|---|---|---|---|
| `tools/ha-voice-input-check.py` (280 checks) | x86-64 debug | 46.30.0, 46.34.0 | PASS |
| the same, 8 runs | aarch64 release, QEMU | 46.30.0, 46.34.0 | 6 PASS in a row; 2 failures before that, explained below |
| `cargo test --workspace --all-features` (62 tests) | x86-64, 10 runs | none | no failure |
| the same | aarch64, QEMU | none | no failure |
| `tools/ha-voice-check.py` (55), `tools/ha-api-check.py` (88) | default build, x86-64 and aarch64 under QEMU | 46.30.0 (x86-64), 46.34.0 (aarch64) | PASS |
| build only | armv7 release, with and without the feature | none | builds |

The version pinned in CI, 46.35.1, was not available in this container, which installs only packages older than three days.

The two failures came while other builds loaded the host. One was the check's own mistake: it required the closing block to end after the press, but a block that is processed late already sees the press and closes sooner, which is safe. The other run was aborted by the stall limit: the capture thread was not scheduled for 100 ms, so the input closed as it should. Running 28 busy loops on 14 cores reproduces that failure. **The check needs a host that schedules the agent within 100 ms**; the agent logs `the capture ran N ms late`.

```sh
cargo test -p voice-input --features simulation
cargo build -p opendot-agent --features simulated-voice-input
python -I tools/ha-voice-input-check.py target/debug/opendot-agent
```

## Limits

- The switch, its latency and the capture timestamps are simulated. The real latency has to be measured before any hardware source is considered.
- A pulse shorter than the driver's debounce produces no event and cannot be noticed.
- The capture timestamps are trusted. A source that reports them too early or too late by less than the gate's 5 ms tolerance is not noticed. Clock drift across the retention is not compensated ([mic.md](mic.md)).
- QEMU user mode shows that the AArch64 code gives the same samples, not how fast the Echo's CPU is.
- Audio lags by the retention: 210 ms with the 110 ms profile. A run cannot start again for at least 250 ms after the last one.
- A client that takes more than about a second to accept a run loses it: the queue fills and the input closes.
- micprobe's gate keeps a list of its events. Nothing empties it, so it grows slowly in a process that runs for a long time.
- Which microphone to use, gain and echo cancellation are open.
- `noise_session_reconnect_and_concurrency`, older than this work, fails on one CPU (12 of 12 runs, also on the commit before it) and passed 12 of 12 on all CPUs.
