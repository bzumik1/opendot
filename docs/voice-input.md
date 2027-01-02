# From the microphone pipeline to the voice satellite

The crate `voice-input/` connects micprobe's `Pipeline` for the UL9 layout (6 channels, 96 kHz, [mic.md](mic.md)) to the agent's Assist satellite (16 kHz mono PCM over Noise, [voice-satellite.md](voice-satellite.md)). **All successful voice runs use generated frames. The physical input refuses startup pending mute evidence. No test opens an Echo microphone.**

## What is built

| Part | Where | In the default agent |
|---|---|---|
| Adapter: `Input` (capture side), `Tap` and `Session` (voice side) | `voice-input/src/input.rs`, `tap.rs` | no |
| Whole-period PCM reader and timestamp checks | `voice-input/src/capture.rs`, `pointer.rs` | no |
| Bounded adapter for one interleaved `S32_LE` period, `Input::period` | `voice-input/src/period.rs` | no |
| Deterministic frames and simulated evdev switch, feature `simulation` | `voice-input/src/simulation.rs` | no |
| `--voice simulated-ul9`, feature `simulated-voice-input`; its capture feeds every generated period through `Input::period_with` | `agent/src/voice_input.rs` | no |
| `serve-ul9`, feature `ul9-input` and cfg `opendot_ul9` | `agent/src/live_voice.rs` | no ([optional image binary](#dedicated-ul9-agent)) |
| Shared gated session, mute reporting and 16 kHz frames | `agent/src/tap_voice.rs` | no |
| A wake word that starts a run, `--wake-word`, off without it ([wake-word.md](wake-word.md)) | `wake-word/`, `agent/src/wake.rs` | no |
| `AudioSource::read` can answer *pending* and *lost*; a source can refuse a start | `agent/src/voice.rs` | yes, unused by `synthetic` |

Two sources are easy to confuse:

| | `synthetic` | `simulated-ul9` |
|---|---|---|
| Build | default | only with the feature `simulated-voice-input` |
| Audio | a 16 kHz number sequence made in the agent | generated UL9 frames through micprobe's `Pipeline`, its filter, retention and gate |
| Mute | typed on the console (`mute on`, `mute off`) | a simulated evdev switch; the console cannot unmute |
| What a pass shows | the voice protocol | the voice protocol **and** the gate in front of it |
| Described in | [voice-satellite.md](voice-satellite.md) | here |

The default build refuses `--voice simulated-ul9`. The [dedicated UL9 agent](#dedicated-ul9-agent) has a separate hardware path that currently refuses startup without verified mute evidence. The simulation adapter `Input` accepts only a switch that implements `SimulatedSwitch`; that trait is sealed inside the crate and only the simulation implements it, so code that passes micprobe's real evdev opener does not compile. `Input` also refuses micprobe's live and simulated profiles, whatever evidence they name.

| Value (feature build only) | Meaning |
|---|---|
| `simulated-ul9` | micprobe's synthetic profile, which assumes a switch latency of 250 ms |
| `simulated-ul9:MS` | the same with another assumed latency, 0–1000 ms |
| `simulated-ul9:age50` | require a switch reading younger than 50 ms instead of 100 ms, keeping the 250 ms assumed switch latency |
| `simulated-ul9:unverified` | polarity unknown: never opens |
| `simulated-ul9:stepped` | the input's clock advances with the capture instead of the host's clock; can be combined with `MS`, `age50` or `unverified` |

At the start the agent prints `input: gate profile=synthetic latency_ms=250 retention_frames=33612 reference_offset=5602 max_rate_error_ppm=500 proof=none`. `proof=none` is the point: nothing here is evidence about a real switch.

The console takes `start FRAMES`, `stop`, `status` and the simulated events `press LATENCY_MS`, `release`, `pulse MS`, `xrun`, `gap`, `clock`, `drift PPM`, `events`, `unplug`, `stall` and `say N`, which adds recording *N* of the `--simulated-speech` options to the three microphones. It has no `mute off`: only the gate can unmute.

## Rules

- **Verified events, not polling.** `Input` builds `MuteEvents` itself and has no method that takes a reading, so a `MuteSensor` that only polls cannot drive it.
- **One microphone, no references.** One of the three microphones is selected by number; a reference channel cannot be selected. The other channels go through the mute gate, are not filtered and are dropped inside the adapter. There is no mix and no gain.
- **Closed by default.** Unknown or unverified polarity, a lost or failed switch, lost events, a press, a pulse, an xrun, a gap, a bad or future timestamp, a malformed block, a full queue or a stalled capture closes the input. Closing overwrites and drops the queue and ends the session for good.
- **Opening** needs the gate's 250 ms of verified unmuted state again, and then a new explicit `start`.
- **The end of any run** (stop, end of the audio, the client heard enough, disconnect) also empties the retention and starts a new 250 ms hold. Home Assistant's answer is not aborted by it.
- **A listener hears only what the gate released.** `Input::period_with` (`block_with` for planar blocks) hands the released samples of one period to a closure, and only when the input is open after that block. Nothing else in the agent sees audio outside a run; the only user is the wake word.
- **Only audio captured after `start`, to the frame.** The retention, the filter's history and the part of the block in progress at `start` that came before it are skipped. The first sample kept has no filter input older than `start` plus 5 ms. The 5 ms are the error of a capture timestamp that the gate tolerates without noticing; without them a run could hold that much from before the start.
- **What waits for the client is bounded.** From `start` on, released samples go into a queue of 16 000 samples (1 s) in memory, until the client has accepted the run. This is the only place where audio waits. If the queue overflows, the whole run is aborted, not shortened. The queue is overwritten and dropped with every end of a run and every reason that closes the input, and a new run begins with an empty one.
- **A long-lived input keeps a bounded history.** `Input` limits the gate's list of events to the newest `EVENTS_KEPT` (256); `Input::events_dropped()` counts the older ones that were discarded and `Input::closures()` counts every closure whatever the list holds. The limit changes no decision of the gate: only the list is trimmed. micprobe's own `Gate` and its reports keep the complete history unless a caller sets a limit with `limit_events`.
- **`Session::capture()`** says whether the audio of the run is not yet, being or no longer captured, or lost. The log has `voice: run N ready to speak`, and the simulated ring shows it ([voice-peripherals.md](voice-peripherals.md)).
- **A lost input ends the run at once**, also while the client has not answered yet. Before, that was noticed only with the first frame.

### The policy is given, not assumed

`Input::ul9` takes micprobe's `Policy` from the caller and has no default. The retention, the reference offset, the samples skipped after a start and the stall limit all come from that policy through the pipeline. The offset is not a constant: code that needs it has to ask (`reference_offset()`).

| Assumed latency | Retention (frames at 96 kHz) | Reference offset (samples at 16 kHz) |
|---|---|---|
| 110 ms | 20 166 | 3361 |
| 250 ms | 33 612 (350.1 ms) | 5602 |
| 333 ms | 41 586 | 6931 |

The retention is the switch reading age limit (100 ms by default) plus the assumed latency, lengthened by the tolerated 500 ppm of clock error and rounded up to whole output samples.

A policy is refused if it is not synthetic, if it assumes more than 1000 ms, if its hold is below 250 ms, if it tolerates older readings, larger clock errors, more drift, a longer anchor lead or longer zero runs than micprobe's own, or if its rate is not 96 kHz.

The optional `age50` profile retains 28,812 frames at 96 kHz (4,802 output samples) with the default latency. It cuts 50 ms of buffering by requiring a more recent switch query. A delayed poll or stalled input can close the gate sooner. A unit test checks starts one nanosecond before and exactly at each limit. The switch delay budget remains 24,012 frames including clock error. The opening hold, detector threshold and first permissible capture time relative to the decision are unchanged.

With the host's clock, the simulated `gap` closes the input in another place under `age50`. The gap is 50 ms of lost capture, so no block arrives for at least 50 ms and the audio tap reaches its own limit first: it discards the queue and ends the run (`aborting, the input closed`), and the gate is reset before the next block. The gate then reports `rate-unqualified` instead of `unsynced`. The run ends sooner, not later. With the default 100 ms, and with the stepped clock, the gate itself finds the gap and reports `unsynced`. `tools/ha-core-input-check.py` accepts both reasons only for `simulated-ul9:age50`.

On 20 December 2026, `tools/ha-core-check.sh AGENT simulated-ul9:age50:stepped` passed 453 checks with isolated Home Assistant Core on the HP host. With simulated mute reports 100 and 250 ms after the press the last samples at the speech engine were respectively 234.9 and 81.9 ms before the press. The 600 ms control exceeded the assumption and exposed 4,416 post-press samples. This is a reason to require hardware measurements before selecting a policy. See the [wake timing comparison](wake-word.md#shorter-switch-reading-lifetime).

**250 ms is a test profile, not a measured or recommended value.** What is known of the real switch path is in [mic.md](mic.md).

### Switch reading age at delivery

The input measures age from the start of the switch query. Time spent collecting events, processing the period and waiting for the audio queue counts against the same budget. Under the default policy, a query that took 50 ms has less than 50 ms left. A start at exactly 100 ms is refused. A clock value earlier than the reading also invalidates it.

Before releasing audio, the input checks the current unmuted reading and, if already open, the previous reading. If either has expired, it clears the queue and withholds the period from the wake word listener even if there is no active session. Recovery requires a fresh hold. Starting, restarting or reading a session cannot extend the lifetime of the last reading. The injected monotonic clock runs under the queue lock for these checks and must return promptly without calling back into the input, tap or session.

The input checks the reading again under the queue lock when the listener returns. At expiry it reports a clock fault, discards pending audio and invalidates the session before returning to the caller. A stall already observed by another tap operation during that callback still counts if the clock moves back. The callback may have processed samples while the reading was fresh. The check cannot retract those samples or interrupt a running callback. Session reads and starts enforce the deadline independently.

Tests advance the clock inside the callback to one nanosecond before the 100 ms limit, exactly to the limit and past it. They also cover an active queue and a refused start followed by clock reversal. The simulation tests delay a switch query by 100 or 150 ms with and without a session. They check the listener, queue, lost session and hold. A separate 50 ms delay tests admission one nanosecond before expiry and at expiry. These checks cover software delays after polling begins. They cannot detect an unreported physical press or bound the time before an event reaches the kernel.

### Interrupting a session during a switch poll

The simulated input passes a one-shot queue close to `MuteEvents::poll_guarded`. A failed, muted or inconsistent state query revokes the tap before draining events. A mute edge or lost-event marker revokes it before the next device read. A failed drain revokes it before validating timestamps. The poll still finishes so the gate and agent can report the reason. Closing the tap discards the queue and invalidates the current session independently of the voice lock.

The Noise test `encrypted_audio_stops_during_switch_poll` queues generated samples and pauses the capture thread at the clock read after the drain. The client accepts the request while the poll is suspended. Before the fix a failed query could still deliver one audio frame. An unplug, lost events, a press and a pulse must now give the client only a stop request. An unchanged switch must still deliver the frame and end marker. This covers faults observed by the simulated event reader. It cannot detect an unreported hardware change or establish physical mute timing.

### Final check before handing a frame to the connection

A successful queue read can become invalid before the agent hands the message to the connection. After encoding each 512-sample frame or end marker, the sender checks the source again. A lost session aborts the run, drops the remaining queue and sends the stop request without handing over the stale message. A completed capture can still have valid queued audio. The check leaves ordinary capture transitions to the existing observer and precedes the final ring check.

The Noise loopback test `encrypted_audio_rechecks_switch_age_after_dequeue` uses generated periods and advances the switch clock inside the source after a successful read. With both the 50 ms and 100 ms policies it checks a frame and an end marker one nanosecond before expiry and at expiry. Before the fix a frame was delivered at expiry. The test passes on the HP host and under ARM64 user-mode emulation. No physical input or output is involved.

The check ends at the handoff to the connection. It cannot revoke a message already accepted by the transport or bound the time spent sealing it, flushing a partial write or delivering it over the network.

### Drift

The gate measures the sample clock against the host clock and stays closed until the rate is qualified. Up to 500 ppm is covered by the retention. Beyond it the input closes as `unsynced` and does not open again until the rate is back.

## Interleaved periods

`Input::period` and `Input::period_with` take one period as the bytes the capture device would deliver (interleaved `S32_LE`, six 32-bit slots per frame, little-endian, 96 kHz, see [mic.md](mic.md)) and a `Captured`. They decode it with micprobe's existing `Capture::from_s32le` and hand the result to `block_with`. There is no second pipeline: the same gate, the same sealed `SimulatedSwitch`, the same `MuteEvents`, the same timestamp checks, the same queue and the same single selected microphone apply, and nothing here can unmute, confirm hardware or take a `HardwareReading`. `Captured.mono_ns` is the capture time of the **end** of the period, as for `block`.

| Slot | Role | What the input does with it |
|---|---|---|
| 0, 1, 2 | microphones | the one chosen by number goes on; the others are dropped |
| 3 | unwired converter slot | the gate does not see it as speech; it never reaches the output |
| 4, 5 | references | never reach the output |

- **A period is whole or nothing.** An empty period, one whose length is not a multiple of 24 bytes (a cut frame or a stray byte) and one above `MAX_PERIOD_FRAMES` (4800 frames, 50 ms, `MAX_PERIOD_BYTES` = 115 200) all close the input as `malformed-block`, like a malformed planar block: the pipeline is faulted, the queue is overwritten and dropped, a running session ends, nothing is released and the gate needs its 250 ms again. The length is checked before decoding, so an oversized period allocates nothing.
- **The scratch is not kept.** The decoded samples live in a buffer that `Input` uses again for every period. It is overwritten with zeros when the call ends, on every path: success, rejection and, in builds that unwind such as the tests, a panic of the `released` closure. The release profile aborts on a panic, so there the process ends without the overwrite and the kernel takes its memory back. micprobe's copies (the gated block, the normalised samples and the filter's input and output buffers) and the buffer of released samples are used again too and are overwritten before the call returns, in the planar path as well. Some samples stay between calls: the mute gate's delay lines hold up to one retention of all three microphones, the voice filter's history holds the last 240 input samples (2.5 ms) of the chosen one, and during a run the queue holds what the client has not read. Every close of the gate overwrites the delay lines. The history is overwritten when the pipeline finds the gate closed at a block, and on a fault or an xrun. A run that is dropped or found stalled closes only the queue; the delay lines and the history are overwritten at the next period. Dropping `Input` closes the session, overwrites the queue and the delay lines and frees the history as it is. The caller's own byte buffer and whatever `released` copies are the caller's, and copies on the stack or in registers are not overwritten.
- **The simulated agent capture uses it for every period.** In `--voice simulated-ul9` (both clocks, with and without `--wake-word`) the capture thread takes each block from the generator, encodes it with micprobe's `Capture::to_s32le` into the interleaved bytes of one period and gives only those bytes to `Input::period_with`. The decision, the timing (the due time, the sleep and the stepped clock are taken from the block before it is encoded and are not changed), the released samples for the wake word, the references and the unwired slot are those of the planar path, which the voice-input tests still cover. The bytes of the period and the planar block they come from are overwritten with zeros when the period has been delivered. The console has no command that produces a bad period, there is no option for it and no fault injection in the build; the periods the generator makes are always whole.
- **The bound is the adapter's, not the device's.** 4800 frames is a limit chosen for memory and for the gate's timing; it is not a measured period size.

What the tests show, with generated fixtures only (the bytes are built by hand with `to_le_bytes`, not by micprobe's encoder `Capture::to_s32le`; only the fixtures of `tests/wipe.rs` and of `no_sample_stays_in_the_reused_buffers_after_a_period` in `src/period.rs` use that encoder):

- the same scenario, fed once as planar blocks and once as periods, gives equal states, equal released samples, equal queued PCM, equal gate events and closure counts, and equal dropped counts, for each of the three microphones, with a press, a release, a session and its end, speech, an xrun, and with samples at `i32::MIN`, `i32::MAX`, −1 and 1 (signedness);
- loud full-scale noise in the unwired and the reference slots, and rewritten samples in the microphones that are not chosen, change nothing the chosen microphone gives;
- big-endian bytes, the first two slots swapped, and the channels one after another instead of interleaved each give different audio, so the checks can see those mistakes;
- the largest period is accepted and one frame more is closed; each of an empty period, a cut frame, a stray byte, an oversized period and a period dated in the future closes, drops the queue and the session, and holds the input closed until a new hold and a new `start`;
- the decoded scratch is zero after the guard ends and after a panic unwinds it (test builds only, since the release profile aborts);
- `tests/wipe.rs` gives every channel a constant level it knows and searches the heap buffers for samples of these levels, live ones and those just being freed. It covers the delay lines, the decoded and the gated block, the filter's buffers, the released samples and the queue; it knows these buffers by their size and alignment, refuses an allocation of 512 bytes or more whose size and alignment it does not know, and does not read smaller ones. A foreign buffer with a known size and alignment counts as a known one. In an open input it finds such samples only in the delay lines, the filter's history and, while a run is read, the queue; after each way of closing it finds none, and after dropping an open input only the filter's history. It cannot see samples of another value, and it does not read the stack or the registers.

What the agent's tests show on the same path (`agent/src/voice_input.rs`, stepped clock, an empty period, a cut frame, a stray byte and an oversized one in turn, each handed to the capture's own delivery step in place of the generated period):

- a run that is `starting` ends at once: the run is idle, the mute state is unknown, a new `start` is refused as `the mute state is unknown`, the tap refuses a session, and the input opens again only after the gate's 250 ms, when a new `start` is a new run;
- loud speech queued for a session that nobody has read yet is dropped, the session reads `Lost` with nothing, and the session of the next run, after the input has opened again, contains no sample near the level of that speech;
- with `OPENDOT_WAKE_WORD_MODEL` set (`cargo test -p opendot-agent --features simulated-voice-input a_malformed_period_clears -- --ignored`), a listener that has been hearing is cleared by the bad period, and hears again after the input has opened. The default suite does not run this part, because the pinned models are not in the repository. Without the clearing in the capture the test fails.

A second test (`a_malformed_period_aborts_a_streaming_run_and_leaves_nothing_for_the_next`) runs the same four periods against the real agent voice state behind the Noise API server, with a local Noise test client subscribed, the capture driven step by step with the same delivery step:

- the run is `streaming` and the client has received whole frames that are not the synthetic frames and have the level of the simulated microphone noise, with loud speech queued behind them in the tap;
- the bad period closes the input as `malformed`; the voice state is at once `aborting` or `draining`, the mute state is unknown, and the tap has dropped at least ten frames of queued audio;
- the client gets exactly the frames the voice had sent when the bad period arrived, none of them loud, then the empty run request that aborts the run, then nothing more (a ping is answered with nothing in between);
- after the client's `run-end` the voice is idle; a `start` is refused as `the mute state is unknown` after the run ended and at every step until the gate opens, which takes at least 250 ms of audio; the mute state turns off only when the input is open;
- the next run of 12 frames, started after the gate opened, delivers 12 whole frames and the end marker, all at the noise level, none from the dropped queue.

The test paces the client's reads against the voice's real clock (a frame every 32 ms, one second of lag allowed), and the tap holds one second of audio, so the amounts of stepped audio in it are chosen to stay under both. Under heavy load that pacing can fail the test, not pass it falsely. With the bad period's mute change removed from the capture the test fails, and with the tap's drop of its queue removed it fails. Removing the capture's call to `captured()` does not make it fail, because the mute change aborts the run first. The test does not use the console, a build option or any other path to inject a period.

What this does **not** show, and what is a hardware gap:

- Nobody has captured a period from the real UL9 device through this path. The period size, the number of periods and how ALSA delivers them on the Echo are unknown. There is no source in the agent for it, and no option that reads a device, a file or stdin.
- The slot order is TECHO5's statement for one unit and the TLV320ADC5140 board. micprobe reports it as `assumed`; a period cannot prove it, and swapping two microphone slots changes none of this input's checks except which microphone is heard. An AK5704 board is untested.
- A period of five channels with a frame count that is a multiple of six has a valid length. The byte count cannot tell the channel count; the device configuration has to.
- Where the capture timestamp of a period comes from on the Echo (the ALSA timestamp of the last frame, and its error) is not known; a wrong one is noticed only beyond the gate's 5 ms tolerance.
- The real mute switch, its latency and its polarity are as in [mic.md](mic.md). `Input` still accepts only the simulated switch.

## What is guaranteed, and from when

Let *L* be the real time from the press to the kernel's report, *A* the assumed latency. If *L* ≤ *A* and the timestamps are honest, no sample that contains anything captured after the press reaches the socket, now or after the next opening.

If *L* > *A*, nothing is guaranteed. How much leaves then depends on the age of the switch reading. The gate accepts readings up to 100 ms old, so in the worst case *L* − *A* can leave: 50 ms at 300 ms, 150 ms at 400 ms, 350 ms at 600 ms. `Input` reads the switch afresh for every block, so in this simulation a leak appears only above *L* = retention, about 350 ms, and is at most *L* − 350 ms. **That 251 and 300 ms leaked nothing below is this margin, not a guarantee.**

Audio captured **before** the press is another matter:

- Frames already handed to the socket cannot be recalled. They may arrive at the client after the press. If you press mute while you speak, a little of what you said just before the press can still reach your own Home Assistant, because it is already in the kernel's TCP queue: about 0.65 s by calculation, which is not measured and not a guaranteed maximum.
- Until the switch reports, the agent does not know of the press and goes on sending older audio out of the retention. The table counts these samples as "sent after the press".
- Once the input closes, no further frame is taken from it, and what waits in the input is dropped. The one frame whose sending has already begun may still have to be finished before the stop (see [Order on the wire](voice-satellite.md#a-client-that-stops-taking-audio)).

## Copies in the agent's memory

On its way to the socket a frame is copied several times: from the input, into the frame, into the API message, into the queue of the connection and, with Noise, into the buffer that is encrypted. The queue of the input (`voice-input/src/tap.rs`) overwrites samples with volatile writes when they are read or discarded, and `agent/src/wiped.rs` does the same with each later copy when it is no longer needed: after the send, after an error, when a run is stopped and when a connection ends with messages in its queue. Without Noise the frame on its way to the kernel is wiped once the kernel has taken all of it.

The cipher library keeps blocks of the plain audio on the stack while it encrypts. The agent therefore also clears the 8 KiB of stack below the call. This is best effort: what stays on the stack, and how deep, depends on the compiler, the target, the build options and the stack layout. The tests check it in their own release builds, which differ from the installed agent in the allocator, the test code and the handling of panics.

The agent starts with both core limits at 0 and `PR_SET_DUMPABLE` at 0 and does not start if the kernel refuses either. A crash then writes no core dump.

What this does not cover:

- The kernel's socket buffers, and copies outside the agent.
- Root and other privileged access to the running agent.
- The stages before the queue: the capture, the filter and the period buffers. They clear their buffers with ordinary writes, some of which the compiler is asked to keep (`black_box`), which is weaker than a volatile write. The delay line of the gate uses volatile writes.
- CPU registers, and an agent killed by a signal: its memory goes back to the kernel without being wiped.
- The tests find every run of 64 bytes of a frame. They can miss shorter remains.

**For checks and tools:** with `PR_SET_DUMPABLE` at 0, `/proc/PID/fd`, `exe`, `maps` and `wchan` of the agent are closed to its own user. Root with `CAP_SYS_PTRACE` still sees them, as on the device; `cmdline`, `comm`, `stat`, `status` and `limits` stay readable. `tools/ha-peripherals-check.py` and `tools/ha-combined-check.py` look at the open files and therefore need root or `unshare --map-root-user`.

The tests are `agent/src/api_wipe.rs`, `test_memory.rs` and `agent/tests/dumps.rs`. The allocator of the test build searches every block that is freed, and the test then searches the stack of the finished thread. The tests in `voice-input/src/tap.rs` look at the slots of the queue after a read and after a discard. `voice-input.yml` repeats these memory tests in the release build with musl, for ARM64 under QEMU and for x86-64, because an optimized build leaves other remains than a debug build. It runs `dumps.rs` with musl only on x86-64, because QEMU's user mode does not show the limits and the dump flag of a real ARM64 process.

## Verification

### Inputs of this integration

| From | Commit |
|---|---|
| this branch before | `803a2962a50ca3541bfb7c7c2586cf400579307e` |
| micprobe: profiles, dynamic offset, drift | `03c3db17ab114c71a6f71c2d26ffd2c3f9df9d50` |
| voice satellite: reconnect fix `8762d2c`, real Home Assistant, single client, pings, pace checks | `4ea672db0a95bff120dc3c0b30ae0e4c2655ae52` |

### How the audio is compared

`tools/ha-voice-input-check.py` runs the agent on loopback and connects the real aioesphomeapi with Noise. It has its own Python implementation of the frames, the filter and the retention, finds the only capture frame at which the received audio fits, and compares **every** sample. From that it knows the newest capture frame in every sample. Blocks are irregular, 1 to 1500 frames.

Each press checks that audio had reached the client before it, that nothing captured after it arrives, that the release alone sends nothing, and that a new `start` sends only audio captured after that start. 400 and 600 ms are the positive controls: there the leak **must** be found, so a check that cannot see one fails.

The stepped input check disconnects the client after ten frames. It covers both orderly and abrupt loss with an immediate replacement and with a 600 ms delay. In the delayed cases the client accepts audio without sending `RUN_START` or `STT_START`. In each pair the replacement either delivers the old `RUN_END` or lets the [reconnect wait](voice-satellite.md#connection-loss) expire. During the wait a start must be refused. After it ends the client must receive no replay, and the next explicit request must contain only fresh samples. The input's 250 ms hold and the agent's reconnect wait are checked independently.

### Simulated time and real time

The check has two parts, and a run without `--part` does both.

| | `--part simulated-time` | `--part real-time` |
|---|---|---|
| Source | `simulated-ul9:stepped` | `simulated-ul9` |
| The input's clock | advances with each captured block | the host's |
| A busy host | delays the run; a standstill of the check above about 250 ms can still fail a step that needs the input closed | closes the input after 100 ms without capture, and the check **fails** |
| Covers | all latencies, doubts, drift, queue, slow and hanging clients, reconnects, other profiles | a whole run, 250 and 400 ms, a stall of 300 ms, a dropped connection |

Both use the same gate and the same limits. A failed real-time part is never retried or ignored; it prints how often the capture ran late. The first run before the split failed that way: the host delayed the capture by 104 ms and the input closed, as it should. Network and frame pace use the real clock in both parts.

### Output and end of the checks

Some logs of passing checks held binary bytes, also after the final `PASS`, with exit status 0. They came from the Python process of the check, not from the agent. Two threads of the check called `print` at once: the main thread and the one that copies the agent's stderr. In CPython 3.11.2 `TextIOWrapper` releases the interpreter lock while it writes out its pending text. Text another thread adds in that moment is dropped but still counted, so the same number of bytes comes out as whatever the freed memory holds: pieces of the check's own heap, while real lines are missing. That heap also holds the throwaway key and the synthetic audio of the run, so such a log is not safe to publish. The damage shows once output goes to a file or pipe, more often if the reader is slow. Python 3.12.3 and 3.14.10 gave no foreign bytes in the same experiment, only lines broken in two.

`tools/check_run.py` now carries the output and the end of all Python checks:

- each line is one write and one flush under one lock;
- an agent is stopped in one place: kill, wait, read its log to the end. Before, its last lines could miss the check that no key is in the log;
- `PASS` is the last thing printed, after the event loop and its threads are gone. An agent that panicked or ended by itself, an agent log that is not text, a failed thread and an asyncio task whose exception nobody read now fail the run. The damaged bytes are counted, not printed;
- the loopback proxy of the checks with a stalled or lost connection is a process of its own, so the check cannot see its threads. A thread that fails there ends the proxy with status 1. Before `PASS` the proxy has to be running still and to end with status 0 within 10 s once its input closes; anything else fails the run;
- a failed check with a running agent stops it and ends, instead of waiting for it forever.
- a URL in any line, traceback or reason of a failure is replaced by `<URL>`, because the URLs of spoken answers carry tokens; failure messages do not quote the agent's log.

`python -I tools/check_run_test.py` covers this without an agent: whole lines from two threads into a slow pipe, the full log of a killed agent, and the exit status, reason and last line of 23 endings, among them the real proxy with a failure put into its accepting thread and into one that carries data. It fails in 5 of 5 runs with `print`, and likewise without each of: the wait for the log, the asyncio handler, the thread handler, the exit status check, the final check for faults, the stop of agents left running, the exit of the proxy after a failed thread and the check of its status. Without the lock alone it passes: the flush per line is enough in 3.11.2, the lock only spares relying on that.

The repeated runs found two races of their own, both hidden on an idle machine:

- the simulated input logged `input: open` before it unmuted the voice, so a `start` sent on that line could be refused. It now logs after the change. With 30 ms added between the two, the old order fails 3 of 3 runs and the new one passes 3 of 3;
- the check could send `start` before the agent had read the client's subscription. It now waits for the agent to report the client. With the subscription delayed by 1.5 s, the old check fails 3 of 3 runs and the new one passes 3 of 3.

A third one was found by reading the check, not by a failed run. It waited for the log line with the gate profile and then expected the line with the clock to be there already, although the agent writes it next and another thread reads it. It now waits for that line too. With the clock line held back by 1 s, the old check fails 3 of 3 runs and the new one passes 3 of 3; a wrong clock still fails it. `ha-core-input-check.py` always waited.

Old (297abf4) and new in turns on the same CPU, at nice 19, Python 3.11.2, on a host shared with other builds:

| Check | Runs each | Old: runs with foreign bytes | Old: failed | New: runs with foreign bytes | New: failed |
|---|---|---|---|---|---|
| `ha-api-check.py`, x86-64 and aarch64 | 20 | 0 | 0 | 0 | 0 |
| `ha-voice-check.py`, x86-64 and aarch64 | 20 | 1 | 0 | 0 | 0 |
| `ha-voice-input-check.py`, simulated time, both | 12 | 1 | 0 | 0 | 0 |
| `ha-voice-input-check.py`, real time, both | 20 | 2 | 2, unmute race | 0 | 0 |
| the same, x86-64, output read at about 250 kB/s | 15 | 4 | 0 | 0 | 1 |

The one failure is the positive control at 400 ms, in a run in which the capture stood still for up to 106 ms. In an earlier series, with the host's load near 20 on 14 CPUs, more runs failed with timeouts and standstills of up to 4.4 s; these checks need a host that lets them run.

### Results

2026-12-19, Debian 12 container without a network, Rust 1.100.0, Python 3.11.2, QEMU 7.2.22, everything pinned to one CPU at nice 19 on a busy host.

aarch64 release build under QEMU, aioesphomeapi 46.35.1, simulated time:

| Assumed | Switch reports after | Samples sent before / after the press | Captured after the press | Newest sample relative to the press |
|---|---|---|---|---|
| 250 ms | 0 ms | 5632 / 0 | 0 | 366.1 ms before |
| 250 ms | 100 ms | 15360 / 1536 | 0 | 279.1 ms before |
| 250 ms | 105 ms | 8704 / 1536 | 0 | 271.0 ms before |
| 250 ms | 249 ms | 6144 / 4096 | 0 | 127.1 ms before |
| 250 ms | 249 ms, +400 ppm | 6144 / 4096 | 0 | 112.7 ms before |
| 250 ms | 249 ms, −400 ppm | 6144 / 4096 | 0 | 128.0 ms before |
| 250 ms | **250 ms** | 10240 / 4096 | 0 | 122.4 ms before |
| 250 ms | 251 ms, not guaranteed | 6144 / 4096 | 0 | 114.8 ms before |
| 250 ms | 300 ms, not guaranteed | 6144 / 4608 | 0 | 91.0 ms before |
| 250 ms | 400 ms, control | 6144 / 6656 | 628 | 39.2 ms **after** |
| 250 ms | 600 ms, control | 6144 / 9728 | 3659 | 228.7 ms **after** |
| 110 ms | 110 ms | 6144 / 2048 | 0 | 182.2 ms before |
| 333 ms | 333 ms | 6144 / 5632 | 0 | 111.4 ms before |

| Check | Build | aioesphomeapi | Result |
|---|---|---|---|
| `ha-voice-input-check.py --part simulated-time` (465 checks) | x86-64 debug | 46.35.1, 46.30.0 | PASS |
| the same | aarch64 release, QEMU | 46.35.1 | PASS |
| `ha-voice-input-check.py --part real-time` (71 checks) | x86-64 debug; aarch64 release, QEMU | 46.35.1 | 3 of 3 each |
| `ha-voice-check.py` (131), `synthetic` | default, x86-64 debug | 46.35.1 | 15 of 15, after the fix in [voice-satellite.md](voice-satellite.md) |
| the same | default, aarch64 release, QEMU | 46.35.1 | 3 of 3 |
| `ha-api-check.py` (88), voice off | default, both | 46.35.1 | PASS |
| `cargo test --workspace --all-features` (78 tests) | x86-64; aarch64, QEMU | none | no failure |
| `cargo test` (52 tests) | default, x86-64 | none | no failure |
| `noise_session_reconnect_and_concurrency` | x86-64 | none | 0 of 200 failed |
| micprobe `cargo test` (208 tests) | x86-64 | none | no failure |
| the same | aarch64, QEMU | none | no failure |
| build only | armv7 release, default | none | builds |

For aarch64, `MICPROBE_TEST_RUNNER` names the runner for the tests that start `micprobe` as a process ([mic.md](mic.md)); without it and without `binfmt_misc` all of them fail with `Exec format error`.

`cargo test -p voice-input --features simulation` covers the same without a network, with a clock the test controls: random presses at any point of a block, eight profiles each at its exact bound, controls from 251 to 600 ms, drift within and beyond the tolerance, 20 runs in a row that share no sample, doubts, overflow and stall. Eight deliberate faults in the adapter, such as a retention cut to 140 ms, a fixed offset or no rate check, each make it fail.

### With a real Home Assistant Core

`tools/ha-core-input-check.py` puts the same source in front of Home Assistant Core 2026.12.2 and a test STT that records what it gets. Isolation and what is replaced are as in [voice-satellite.md](voice-satellite.md): no route out, no real Home Assistant, no live input. The samples are located in **the audio the STT received**, so the result covers everything up to Home Assistant's speech engine.

| Source | Build | Checks | Result |
|---|---|---|---|
| `synthetic` | default | 169 | PASS |
| `synthetic` | `simulated-voice-input` | 169 | PASS |
| `simulated-ul9:stepped` | `simulated-voice-input` | 453 | PASS |
| `simulated-ul9` (real time) | `simulated-voice-input` | 453 | PASS |

At the STT, stepped clock:

| Switch reports after | Samples | Captured after the press | Newest sample relative to the press |
|---|---|---|---|
| 100 ms | 7040 | 0 | 280.9 ms before |
| 250 ms | 9600 | 0 | 127.4 ms before |
| 600 ms, control | 15360 | 3644 | 227.7 ms **after** |

The two UL9 runs used a static x86-64 release agent built from `3edd5ad` with `simulated-voice-input`. The container had only loopback. Home Assistant selected `lo` through its temporary `core.network` settings and connected directly to the agent over Noise. This check does not exercise discovery.

Each mute aborts the run before a transcript, refuses a start while muted and leaves the satellite idle after release. The test also interrupts streaming with an xrun, a gap, lost switch events, a simulated switch disconnect and a 30 ms mute pulse. For each of these five cases the test records the capture position before injecting the fault. The newest source frame contributing to the audio at the test STT must precede that position, or the simulated press for the pulse. The input must wait at least 250 ms before reopening. For a disconnected switch the test measures from the verification step on reconnection. For a pulse it measures from release.

Recovery must start no new request, pipeline or STT call. After two seconds of silence an explicit start must deliver a complete new run with no samples from before that start. Disabling and enabling the integration during a run also requires a fresh start. After reconnection the Voice notice must still warn the user to check the interrupted request. The next successful run must clear that warning. The pace check uses `frame_pace.py`. The 600 ms control deliberately exceeds the assumed switch latency and must expose post-press samples.

The same source together with the sensors, with reads that hang, age and return during runs and mute, is in [home-assistant.md](home-assistant.md#voice-and-the-sensors-together-in-home-assistant-core).

```sh
cargo test -p voice-input --features simulation
cargo build -p opendot-agent --features simulated-voice-input
python -I tools/ha-voice-input-check.py target/debug/opendot-agent
RUSTFLAGS="-C target-feature=+crt-static" cargo build --locked --release -p opendot-agent --features simulated-voice-input --target x86_64-unknown-linux-gnu
tools/ha-core-check.sh target/x86_64-unknown-linux-gnu/release/opendot-agent simulated-ul9:stepped
tools/ha-core-check.sh target/x86_64-unknown-linux-gnu/release/opendot-agent simulated-ul9
```

## Losing a Linux input queue during generated speech

The [ARM64 Linux guest](amp-probe.md#arm64-workqueue-test) runs [a separate test executable](../tools/input-probe/keys.rs) with the input, period, simulation and tap modules compiled from this tree. Only this executable supplies a local switch adapter for the synthetic input under `/sys/devices/key-lab`. The agent cannot select this adapter. The test uses Linux evdev, including the two file descriptors used by `MuteEvents`. The UL9 periods and their clock are generated. No ALSA device is opened and no hardware reading is produced.

The [edge test](../tools/input-probe/edges.rs) checks two independent pairs of descriptors against the guest monotonic clock. A short press between polls must preserve both edges and revoke access even when the cached switch is already open. After overflow both edges disappear and loss must still revoke access. A reader with unverified polarity must return only unknown readings.

The [stream test](../tools/input-probe/voice.rs) delivers interleaved six-channel S32_LE periods of 960 frames. It reads nonzero 16 kHz audio, leaves a known number of samples in the session queue and sends a mute pulse followed by enough button events to overflow the kernel queue. The cached switch has already returned to open. The next period must report `EventsLost`, skip the listener callback and discard every queued sample before the second event read. After at least 250 ms of generated time a fresh session can deliver audio. The old session must remain lost. Unregistering the device during the fresh session must discard all queued samples before the first event read following the failed state query. A failed reopen keeps the tap closed.

A separate stream starts with an open switch. The guest holds Mute and floods the queue until the original press is lost. No switch edge follows. The tap must discard the queued audio before the second read and refuse new sessions for 100 generated periods while held and 100 more after release. The old session must remain lost throughout. The test requires the `INPUT-HIDDEN` result on both ring layouts.

On 2026-12-20 the Linux 6.12.120 guest passed both checks. In a separate build, querying the cached state on the event descriptor erased the pulse and failed the edge check. A build that omitted immediate queue closure in the input callback failed before the second event read.

This verifies revocation at the tap. It does not measure real switch latency, prove the wiring or retract a sample already read by a network client.

## Reading one UL9 period

`voice_input::capture::Reader` owns one configured PCM backend and its pointer history. The caller supplies the negotiated period and buffer sizes in frames. A period must fit in the buffer and contain 1 to 4800 frames. Each destination must have exactly 24 bytes per frame. The adapter checks these sizes before waiting. The backend must enforce the six-channel interleaved S32_LE format at 96 kHz.

The reader asks the backend to wait up to 80 ms, takes one running status, validates the timestamps and pointer, then makes one nonblocking read. The backend returns a frame count. Only an exact count releases a `Timing` and the filled buffer. The wait budget leaves 20 ms below the default 100 ms switch freshness limit. It does not bound scheduling delays or the duration of a backend call. The input must still check freshness separately, especially with the 50 ms profile.

Any error clears the whole destination before requesting a halt. A timeout, short or oversized transfer, wrong state, overrun, invalid geometry, wrong destination size, clock failure and backend error have distinct results. The first fault persists. No subsequent call waits or reads. Halt runs at most once, including on drop. A halt failure remains available through `halt()` without replacing the original capture error. Recovery requires a new reader and fresh clock history.

The agent's capture handler maps an overrun to `Input::xrun` and all other capture failures to `Input::fault`. Both clear the wake listener and invalidate the switch state. The streaming and wake listener tests above also exercise all eight fault variants. The simulated console advances its own frame count on an injected xrun. A PCM fault does not advance that simulated clock.

The default reader uses no ALSA symbols. Two mutually exclusive Rust cfgs link libasound on 64-bit Linux (aarch64 or x86_64). Only `opendot_aloop` exposes the Loopback opener for generated data. The `opendot_ul9` build exposes [Ul9](../voice-input/src/alsa/live.rs) with a gated tap. It cannot be built with the `simulation` feature. The optional image build sets `opendot_ul9` only for the separate UL9 binary.

### Physical input admission

`Ul9::open` takes the input and CPLD paths, the microphone layout and a microphone index. It accepts both supported layouts and indices zero through two. There is no caller-supplied polarity, timing policy, PCM name, clock or replacement switch. [HardwareSwitch::prepare](../tools/micprobe/src/hardware/switch.rs) currently returns `Unsupported` before looking up either path because the reader has no verified polarity or latency bound. The claimed layout also names the converter, and evidence will count for [one board variant](mute-evidence.md#one-board-variant) only, so an AK5704 layout stays refused. No ALSA control or PCM is opened. Connecting a real agent still requires board-specific evidence, verified routing and a way to detect every relevant mute transition, including pulses between reads.

The [event reader](mic.md#reading-the-events-mute_eventsrs) also closes on the Mute key independently of switch latency. In the ARM64 Linux guest a generated UL9 stream has a live session and queued nonzero samples when the virtual keyboard reports key down. The queue must be empty before a second evdev read. Another reader attaching during the press must refuse it. After seven 10 ms periods the keyboard releases the key without changing the switch. For another hundred periods the old session must remain lost and a new one must be refused. A separate two-tap check exercises a valid return to the original level with two evdev clients. No physical microphone is involved.

With evidence available, preparation requires an initial verification with matching direct and cached levels, then a checked reading of the same level. Either stable position is accepted. An unknown or changing switch prevents startup. The audio path limits the latency bound to 1–1000 ms. The dedicated agent owns the capture loop and calls `period_with` once per block. Raw bytes stay inside the reader. Each block passes the end timestamp and uncertainty to the same processing code as the simulation. The queue checks freshness from before the CPLD poll so a slow query consumes the available time.

Settling, clock qualification and session rearming can continue with the queue closed. Mute, lost confirmation, capture errors and other terminal closures invalidate the session and stop the PCM. After mute or a transient unknown switch level, the reader clears the pipeline and polls the same bound switch at 20 ms intervals with the PCM closed. Two consecutive checked unmuted levels are required to open a new PCM. A muted or unknown reading restarts this count. The new stream must qualify its clock and complete the full opening hold. Lost events and other latched switch failures prevent recovery. On a capture error the reader revokes access before waiting for ALSA to halt. A second halt error cannot replace the capture fault. The raw scratch buffer and the decoded channel buffers are cleared after processing.

The delay from a physical mute press to a change in the direct CPLD reading is unknown. If the CPLD reports mute while the cached evdev level still says unmuted, the readings disagree. The gate closes as `hardware-unconfirmed` and the pump enters `Waiting` for the ordinary recovery above, even during a total cut. An unknown evdev level also leads to `Waiting`.

A total cut closes the gate as `suspect-cut` only if all three microphones have read exactly zero for at least 50 ms and both the direct CPLD and cached evdev readings still indicate unmuted at classification. If the block ends in this state, the reader discards the session and queued audio, stops the PCM and parks the pump. The service stays closed with the wake detector cleared and the same refusal as an unknown switch. Unmuted and unknown readings never end the park. Only a checked muted reading taken after the end of the block that showed the cut moves the pump to `Waiting`. Recovery then requires two consecutive checked unmuted levels, a new PCM and the full opening hold. The old tap and session are never restored.

If only one or two microphones have reached the 50 ms threshold at block end, `partial-cut` remains terminal. Even a one-frame difference can cause this if the microphones reach the threshold on opposite sides of a block boundary. If the gate was open and the microphones reach the threshold but recover within that same block, the block can end in terminal `unsynced`. A latched switch failure, a failed stop and any capture error also remain terminal. Fake ALSA tests exercise both microphone layouts, including loss of confirmation during a cut, recovery within a block, delayed or absent mute reports and a second cut after reopening.

Before each physical PCM open and again after configuration but before starting capture, the reader checks the 38 mixer switches on the O26–O31 paths of echo64's MT8519 driver. Each must be an active, readable, single boolean control. The same two checks run on every reopen after unmute. The selected profile must match exactly. A missing route, an extra input or a read failure stops capture without trying another profile.

`Ul9::open` keeps the six [UL9 routes](mic.md) for the selected board, including O30 I40 and O31 I41. The agent calls `Ul9::on_demand` with the TI capture profile when built with `ul9-button` without `ul9-improv` and invoked with both `--button-only` and `tlv320adc5140`. Model-based starts and the Improv and ring builds require the six routes.

TI capture requires exactly the four converter routes in [ul9-session.c](../tools/ul9-session.c) with O26 I42, O27 I43, O28 I44 and O29 I45 on. Every other input to O26–O31 must be off, including all inputs to O30 and O31. Each check also lists the controls and rejects missing, duplicate or unexpected names on these outputs. The PCM still carries six interleaved slots. Slots 0–2 are microphones and slot 3 is the unwired converter slot. Slots 4 and 5 are unrouted and supply no reference audio. The agent opens no playback stream and writes no mixer controls.

Both checks are snapshots. DAPM can return cached values for unpowered paths. They cannot detect a later change, an incorrect physical board selection or a misconfigured ADC. A separate supervisor is still needed to own the mixer exclusively, establish and verify the converter and routing state, keep playback disabled and restore the baseline on exit or failure. The diagnostic wrapper does not supervise the agent. Fake ALSA tests invert each switch on each pass for all three profiles, inject read and metadata errors and exercise route changes on reopen. They provide no hardware evidence.

The ARM64 lab builds a separate `opendot_ul9` test executable with fake ALSA functions. It verifies refusal without a single ALSA call, revocation before a failing halt and the session lifecycle for both microphone layouts. The lifecycle test injects artificial switch readings into the private processing loop, checks for nonzero audio, then injects mute, unknown state, an observation failure or an overrun. It requires a lost session, discarded queued samples, cleared scratch space, a closed PCM and refusal of further reads. The muted startup test checks that no ALSA calls occur until two consecutive unmuted readings and the tap remains unavailable after opening the PCM. A separate recovery test uses positive samples before mute and negative samples after reopening. It verifies interrupted unmute attempts, refusal after a simulated guard failure, the initial hold, permanent loss of the old session and the sign of the new samples. These tests cannot establish physical microphone privacy.

### Dedicated UL9 agent

The agent command requires both Cargo feature `ul9-input` and Rust cfg `opendot_ul9`. The latter cannot be combined with the simulation backend. Neither default nor all-feature builds without this cfg expose the command. [`OPENDOT_UL9_RING=1`](buildroot.md) builds a separate, dynamically linked `/usr/bin/opendot-agent-ul9` with `ul9-ring` and `opendot_ul9`. The option defaults to off and requires OpenDot U-Boot. It packages a [dependency notice](agent-notices.md#standalone-ul9-ring-build) and adds no autostart, wake model or keys.

```text
/usr/bin/opendot-agent-ul9 serve-ul9 LISTEN MAC KEY_FILE MODEL SKU MIC EVENT CPLD
```

The command requires an encrypted ESPHome API key matching the MAC and a recognized wake model. It accepts `tlv320adc5140` or `ak5704`, microphone index 0–2, an explicit `/dev/input/eventN` and an explicit `/sys/bus/i2c/devices/N-0008`. It validates the key and model before requesting capture. The current reader refuses the request before opening ALSA or binding the API. There is no automatic board selection, simulated fallback, stdin control, mDNS or playback in this command.

The dedicated command and ordinary `serve` use the same [Voice notice](voice-satellite.md#checking-a-cancelled-request) setup. A preconfigured panel keeps its existing diagnostics. A conflicting observer or a second registration fails. The hardware command reaches this setup only after successful capture admission, which remains blocked pending physical evidence.

The capture loop presents released mono samples and the earliest possible period end to the local listener. The simulated and physical inputs share the wake detector, tap session adapter and mute updates. The adapter supplies 512-sample frames to the encrypted voice service. On terminal input closure the loop clears the detector, invalidates the voice session, stops capture and exits with an error. On SIGTERM or SIGINT the signal handler waits for capture shutdown and the voice service under the existing deadline. During a recoverable mute the API stays up with the wake detector cleared. If the switch is already muted at startup, the agent sets voice mute before binding the API and waits for the same two checked unmuted readings before accessing ALSA.

The ARM64 guest starts the dedicated binary with a disposable key and the Okay Nabu model. Both board selections must refuse for missing mute evidence. Invalid paths, unsupported channel indices and a missing key must fail. The simulation binary must reject the command. Successful encrypted streaming, wake and loss of input are tested with the simulated source. A successful physical start and the complete device-to-Assist path remain untested.

#### Optional Action and Improv worker

With the `ul9-button` Cargo feature and `opendot_ul9` cfg, the same command uses a [button reader](../agent/src/live_voice/buttons.rs). It requires the event node discovered for the panel to match the explicit UL9 input path. Its independent evdev reader takes the polarity from the opened capture, so it uses the evidence admitted for this board. Neither polarity nor timing can be supplied on the command line. The hardware evidence is still unset. The `ul9-improv` feature includes `ul9-button` and adds the Improv writer. The ordinary `ul9-input` build enables neither.

In either build `--button-only` can stand in place of MODEL, as in `serve-ul9 LISTEN MAC KEY_FILE --button-only SKU MIC EVENT CPLD`. The agent then reads no wake model and creates no detector or listener, so the Action tap is the only start and its run request carries no wake phrase. The command stops at `HardwareSwitch::prepare` before device access or API binding while the mute evidence is unset. Without `ul9-button` the option is refused with the usage text. Whether a long press can open the Improv window depends on the build feature, and the usage text states which of the two builds is running. Tests cover arguments, the scripted button panel and simulated route checks. No Echo has run this mode.

A short Action tap toggles Assist only if the voice session and its admission conditions stayed current. In the `ul9-improv` build a long release starts the [Improv window](improv-ble.md#linux-button-owner) when one controller is available. The worker blocks Assist and wake admission for the window. UL9 continues to service its own mute sensor and capture gate. A Bluetooth disconnect ends the window, and a fresh panel read is required before voice can resume. A failed button reader closes the voice service. Shutdown waits for the worker within the existing process shutdown limit.

The worker tests use a scripted panel and synthetic voice. They exercise a switch change across a press, interrupted Assist, physical mute during the window, disconnect, input failure and shutdown while the window blocks. The ARM64 agent still rejects both microphone variants without the required evidence. These tests do not establish physical privacy, radio availability or successful Wi-Fi handover.

[`OPENDOT_UL9_BUTTON=1`](buildroot.md) packages the button worker alone. It builds `opendot-agent` with the `ul9-button` feature and the `opendot_ul9` cfg only, so the ring worker, the sysfs ring writer, the Improv writer and the Bluetooth provisioning path are not compiled in and no LED current limit is involved. The binary goes to the same `/usr/bin/opendot-agent-ul9` path with its own [notice](agent-notices.md#standalone-ul9-button-build) as `ul9-button-crates.txt`. The option defaults to off, requires OpenDot U-Boot and conflicts with `OPENDOT_STOCK_LOADER=1` and with `OPENDOT_UL9_RING=1`. It adds no autostart, init script, wake model or keys, and the agent and its `S60opendot-agent` service stay unchanged. An operator starts it by hand with a provisioned key file.

```text
/usr/bin/opendot-agent-ul9 serve-ul9 LISTEN MAC KEY_FILE --button-only SKU MIC EVENT CPLD
```

The dedicated `ul9-button` build without Improv supports `--button-only` only with `tlv320adc5140`. AK5704 is unsupported in this mode and the agent refuses it before capture. Wake, Improv and ring retain the existing capture and worker paths.

The [demand loop](../agent/src/live_voice/demand.rs) owns the button reader and mute switch on one thread. With verified evidence it keeps PCM closed until a subscribed encrypted Assist client and a fresh Action tap are present together. Release within one second. A suspected cut requires a checked mute before another request. A partial cut ends the service. Unmuting alone never opens PCM.

The loop checks for a quiet panel, an unmuted hardware switch and a current subscription immediately before PCM open and start. A panel read error stops the service. Qualification allows up to 24 seconds for clock checks and the opening hold. The voice service keeps mute unknown until the full gate opens for the same request. Another Action press cancels capture, including qualification.

While Home Assistant considers the request, PCM periods continue through the mute gate without a tap session. Only an accepted API audio response within the 10 second response window starts a fresh session. The tap discards audio from before acceptance, including samples delayed in the pipeline. Its one second queue still limits backlog during streaming. A stale input at acceptance or an overflow during streaming aborts the run. Wait for readiness before speaking. Ordinary demand mode logs readiness once when the run is streaming and capture is running.

When Home Assistant stops listening, dropping the tap session can rearm the gate during a period already in progress. The loop retires that input and closes PCM while Home Assistant finishes processing. Rearming while audio is still required, mute and capture faults cannot complete a supervised command. Ordinary demand mode needs a new tap for each run.

#### Supervised command

The single command variant requires exactly this argument order and the existing Home Assistant device name.

```text
./opendot-agent-ul9 serve-ul9 LISTEN MAC ./api.key --button-only tlv320adc5140 0 /dev/input/event0 /sys/bus/i2c/devices/3-0008 --action-once-fd3 --name NAME
```

The supervisor supplies a connected local sequenced packet socket on descriptor 3. The agent checks its type and parent credentials before reading the key. It retains the descriptor until exit. A fresh authorized tap allows a single ASCII `A`. Only a single ASCII `R` within two seconds can grant capture. The agent repeats the authorization, panel and hardware checks before PCM open and start. It sends a single ASCII `S` only while capture is running and Home Assistant has accepted API audio for this run. The supervised readiness log follows a successful send. If Home Assistant refuses, the agent closes the input without a cue and exits with an error. No audio or logs cross this socket. Unexpected data, channel loss, cancellation or an expired request fail the command.

The supervisor allows 60 seconds for the request and a hard 150 seconds from the request through shutdown, with five seconds of grace after TERM. Progress never extends these limits. Synchronous kernel operations cannot be interrupted by these checks. Success needs a matching subscribed run with audio, a normal pipeline end and an empty API output queue. If speech synthesis starts, the agent requires its end event and sends the response finished message. A disconnect cannot substitute for completion. There is no retry.

Host tests use a socket pair, a scripted panel, an encrypted loopback client, synthetic audio and fake ALSA. The evidence remains unset. No physical timing, microphone privacy or live Home Assistant result has been established.

The dedicated button mode refuses unverified mute evidence. The binary opens no Bluetooth controller and writes no Wi-Fi settings. It omits the `stage1-wifi` and `recover-wifi` commands. The shared peripherals dependency retains `improv-read` but the build enables neither `improv-store` nor `ring-write` and does not link the `ring` crate. Its tests run the real gesture rules of the peripherals library through a scripted panel with holds of two, six, fourteen and twenty seconds, each followed by a tap.

#### Optional UL9 ring worker

With cfg `opendot_ul9`, the `ul9-ring` feature adds the [ring worker](../agent/src/live_voice/ring.rs) to `serve-ul9` and enables `ul9-improv` and the sysfs writer. **Both boards remain blocked.** Neither microphone layout has verified mute polarity and timing, so startup stops before ring discovery. Independently, neither LP5036 nor IS31FL3246 has an approved LED current limit. The worker cannot open the writer without one.

The production worker and the ALSA Loopback tests share [`ring_monitor`](../agent/src/ring_monitor.rs). Assist and wake detection require five seconds of successful probes while unmuted. Probe verification atomically checks mute and the gate closure count before updating ring readiness. Each run needs its own successful blue indication. The first blue confirmation discards PCM queued before confirmation and opens the delivery gate for that run. The worker refreshes blue every 200 ms during active capture and releases it on mute or cancellation. A failed transfer or one taking at least 500 ms suspends Assist. The worker retries release even while muted. Three distinct failures within ten minutes extend the required stable probe interval to ten minutes. Recovery history lasts for the process lifetime. Shutdown gives the workers a shared 3.5 s deadline and requires the final ring release to succeed in under 500 ms.

The host suite passed 200 tests and Clippy passed (`target/ring-monitor-logs/{host-test,clippy}.log`). The ARM64 guest passed all 27 ordered cases in `aloop-run8.log`, including the timed ring wake test and two interruption tests. An earlier run stopped on an unrelated ALSA xrun in `timed_gate` (`aloop-run4-xrun.log`).

The wake test compares every PCM sample handed off by the voice service against the reference derived from raw Loopback PCM. Before the FIR time check described below, the test required only that the nominal start of the delivered interval lie at least one FIR length (241 frames) beyond the last raw read boundary before blue confirmation. That is a position in the source and does not establish when the frames were actually captured. The delivered interval excludes the wake phrase and includes the whole command. The synthetic switch latency of 250 ms gives a retention of 33,612 frames at 96 kHz (about 350 ms). The interruption tests cover mute during the initial blue transfer and while streaming, plus failures of the initial transfer and of a refresh. They check that the run stops without further PCM and that a fresh run needs its own blue confirmation after recovery. These tests use a plaintext test consumer and scripted ring transfers. They exercise neither Noise transport nor physical LED output, microphone wiring or mute timing.

In separate one-case guest boots (`target/ring-mutation-ogyEQM/`), the unmodified wake test passed and closed both ALSA substreams. Removing only `self.0.restart()` failed the PCM start assertion with `PCM starts at 216882, blue followed 228480`. Both numbers are source frame positions, not capture times. 216882 is the nominal start of the matched reference: the first raw frame of the run plus the matched decimated offset times the decimation factor of 6. 228480 is the last raw read boundary before blue confirmation, after the seven delayed periods of the test, and the assertion requires the start to lie at least one FIR length (241 frames) beyond it. The seven delayed periods are a test parameter and are not the 33,612-frame retention. The test asserts that the tap dropped no frames, so its queue was empty at the restart and the run does not show what a restart discards. The 27-case host checker rejected both one-case reports as expected. The guest logs record the control pass and mutant failure. The two checks below address the discard and the capture time separately.

A host test exercises an actual queue discard. [`a_restart_while_captured_frames_are_undelivered_keeps_only_what_follows_it`](../voice-input/tests/input.rs) in `voice-input/tests/input.rs` (SHA-256 `fa6c0142…`) restarts a session while captured frames are still undelivered. The tap's dropped count must rise and nothing may be sent until after the first read that passes the restart frame. The test covers 3 backlogs (9, 35 and 55 ms) × 3 clock drifts (-450, 0 and +450 ppm) × 5 seeds. In every case the received PCM must match exactly one position in the reference. The earliest frame that contributes through the FIR must not precede the restart frame and may follow it by at most the clock error plus 12 frames. A variant that backdates the restart start by 20 ms was rejected at seed 1 in all nine backlog and drift combinations. This is a host test with a simulated clock and does not run in the ARM64 guest.

A candidate change to the wake test was run in an isolated guest (one case `ul9_timed_ring_wake`, with the 50 ms sleep after blue unchanged). It requires the first PCM window to match exactly one reference offset. The earliest raw frame contributing to that window through the FIR is `(offset + 1) * 6 - 241`. For every period that ends after that frame, a lower bound on the capture time of the frame is the period's end time minus its uncertainty minus the time the frames up to that end take at the slowest permitted clock rate. The test takes the maximum of these bounds over the subsequent period ends and requires it not to precede the script's clock reading. That reading is taken immediately before the scripted `Show` call returns true, so it is an anchor of the script and not a measured LED time. The unmodified restart passed. With the start time recorded by the tap backdated by 8 ms, the existing test still passed and the candidate failed with `PCM may predate blue`, 1397239 ns short. There was one boot per case.

The wake test now combines that FIR time check with a deadline instead of the fixed 50 ms sleep: after the seventh delayed period it sleeps until 60 ms after that period's capture end, unless that time has already passed. In the isolated guest, the full suite (A, 28 cases) passed in 142.5 s, and the unmodified `tools/player-loop/ci/test-check.sh` accepted its saved report and rejected all 17 altered reports. Two separate one-case boots changed the test. In B, a 35 ms delay before the scripted `Show` passed, as intended for a positive control. In C, backdating the start time recorded by the tap by 8 ms also passed, which was not expected. The same 8 ms backdate failed in the earlier, different run above. The cause of the difference is unknown. The test gives no guarantee of detecting a backdate of this size. These runs prove neither an actual leak nor stability. There was one boot per case.

Three further one-case instrumented ARM64 ALSA runs of `ul9_timed_ring_wake` (R1 to R3) each put a 35 ms delay before the scripted `Show`, slept until 60 ms after the seventh delayed period's end, and backdated the start time recorded by the tap by 0, 8 and 20 ms. The bound margin is the FIR lower bound on the capture time of the first PCM frame, relative to the `Show` anchor. The restart followed `Show` by 0.4 to 0.6 ms.

| Run | Backdate | Result | `Show` after period 7 end | Skip period (zero-based) | Skip samples | Predicted offset | Observed offset | Bound margin |
|---|---|---|---|---|---|---|---|---|
| R1 | 0 ms | pass | 43.5 ms | 10 | 5482 | 9002 | 3400 | +5649154 ns |
| R2 | 8 ms | pass | 44.7 ms | 9 | 5701 | 8901 | 3299 | +435897 ns |
| R3 | 20 ms | `PCM may predate blue` | 45.1 ms | 9 | 5503 | 8703 | 3101 | -13469966 ns |

In all three runs two periods that ended before `Show` were not read until after it. The starts of R2 and R3 preceded the end of period 9, so it set the skip. The start of R1 followed both of those periods, so period 10 set it.

The offset was predicted before the runs as `(k + 1) * 320 + skip`, with k the zero-based period that set the skip. The prediction failed because it omitted the reference offset of 5602 samples (33,612 retained frames / 6, see [`split.rs`](../tools/micprobe/src/split.rs) and [`tap.rs`](../voice-input/src/tap.rs)). The corrected formula `(k + 1) * 320 + skip - 5602` reproduces all three observed offsets, and recomputing each margin from the six logged period ends reproduces the three margins. The corrected formula was fitted after seeing these runs.

R2 passed with an 8 ms backdate because of which period bounds its first PCM frame. That frame is 19559, `(3299 + 1) * 6 - 241`. Period 9 set the skip, but it ends at frame 19200, before frame 19559, so it cannot bound that frame. Period 10 ends at frame 21120, 1561 frames later. Its end minus uncertainty lies +16704448 ns after `Show`. Subtracting the time 1561 frames take at the slowest permitted rate, `ceil(1561 * 10^15 / (96000 * 999500))` = 16268551 ns, leaves +435897 ns. Periods 11 to 13 give -2324956, -2359153 and -2224326 ns, so period 10 gives the maximum. An intentionally wrong restart time can therefore pass the audio lower-bound test.

A bound is a lower limit on when a frame was captured, not its capture time, and it rests on period-end times that were not evenly spaced (R2's periods 9 and 10 ended 22.9 ms apart). These are three single boots and do not show stability.

The wake test, the client ring test and the encrypted timed tests share one helper, `restart_offsets`, that replaces the range between the offset predicted for the earliest start and the offset predicted for the latest start. The helper returns the discrete union of the offsets that a restart anywhere in a bracket of possible start times can produce. Each start belongs to the first eligible period, in read order, whose end lies strictly after it, so a period that ends no later than an earlier eligible period cannot own a start. For a start owned by zero-based period k the offset is `(k + 1) * 320 + skip - 5602`, which is the corrected formula above, with skip taken from the tap for the time between the start and that period's end. Within the starts that one period owns the offset is monotonic in the start, so the two ends of that interval bound it. Across the boundary between two periods it is not. A later start can give a smaller offset, and the offsets of two periods can leave a gap. The single range between the first and the last start could therefore be empty or contain offsets that no start reaches. The helper builds one range per period and merges the ones that overlap or touch. In the wake test the eligible periods are those read after the scripted `Show` began, each end is reduced by its uncertainty, and the bracket is the two clock readings taken inside the scripted `Show` callback and right after the monitor step that called it. In the other tests every raw period is eligible and the bracket is the pair of clock readings around the call under test, which is the blue transfer in the client ring test. The wake test requires its matched offset to lie in one of the ranges before the FIR time check described above, which is kept unchanged. A host test, `restart_offsets_cover_every_start_in_the_bracket`, compares the helper with an enumeration of every start in the bracket in 12 cases. They include ends out of order and equal ends, a start exactly at an end, brackets that cross one or several ends, a bracket after the last end and a first eligible period past the end of the list. The runs R1 to R3 and the earlier failures in this section are historical. They ran before this helper existed and say nothing about it.

`ul9_timed_ring_client` sends the interrupted runs to a local Noise client through the voice service, with the guest monotonic clock, raw Loopback periods and scripted ring transfers. In the delayed mute case the switch reports a press 250 ms late, after blue confirmation and at least ten sent frames. The first poll after the report must close the input, set mute and request the release. In the failed refresh case the first refresh transfer attempted after at least two successful refreshes and at least ten sent frames fails. No sample may have been dropped since blue confirmation before that transfer. The sent count recorded immediately after the failure must stay unchanged for four more periods and equal the number of frames the client received.

The test searches for the received PCM instead of deriving its position. It decimates a separate prefix of the raw periods: those whose latest end time is at or before the press, or, after the failed refresh, every period captured before the failed transfer, with no claim about when the last of them ended relative to the monitor callback. The offsets compared against the whole received stream are the discrete union that `restart_offsets` gives for a restart between the start and the end of the blue transfer. Exactly one reachable offset must match inside the prefix. Only then must that position equal the one given by received, dropped and held sample counts, and the queue end must lie inside the prefix. The audio is generated, the switch is simulated and no LED is driven.

In a one-case guest boot on the shared diagnostic kernel with `dummy.numdummies=0`, the test passed in 22.00 s. The delayed mute case matched at sample 299 with 20 frames received and 179 samples discarded. The failed refresh case matched at sample 315 with 15 frames received and 483 samples discarded. A 28-case run in the same guest stopped at `ul9_timed_ring_failure` with `Xrun` after 21 passing cases and 116 s. Its remaining six cases did not run. After the 50 ms delay in the ring setup was moved to immediately after the first `State::Open`, a single 28-case run in the same guest passed, left both ALSA substreams closed in every case and powered down. The host checker accepted its report and rejected seventeen altered reports. The wrapper around the run measured 174.6 s of wall time, which includes work outside QEMU, against the 180 s QEMU timeout, so the guest's own margin is not known. Six one-case guest boots, three with the delay after the first read and three with the delay moved, all passed. Both versions passed three of three, so the pass does not show that the `Xrun` is cured. Other QEMU guests were running on the host.

The ring setup has changed again since that run. In the ring setup and the client setup of `ring_interrupt.rs` the fixed 50 ms sleep after the first `State::Open` is replaced by a wait until the `mono_ns` of the period that first opened plus 50 ms. The wait is skipped when that time has already passed. One more full read must then return `State::Open` before the first start. The change widens the margin to the 100 ms stall limit at that start. A one-case instrumented run of the mute case before the change measured the age of the switch reading at its four starts as 56.2, 3.6, 55.3 and 5.3 ms. The two long ages are those at the starts that followed a sleep, which lasted 50.6 and 50.3 ms. A separate one-case instrumented run after the change measured 4.4, 3.1, 5.1 and 3.5 ms. The margin to the limit in these two boots grew from about 44 ms to about 95 ms. Each is one boot and neither failed.

The same check first ran in an earlier candidate that still had the fixed sleep. Four runs of that candidate are labelled A to D here and are unrelated to the runs A to C above. A was a full 28-case run that stopped with `InputClosed` at the first start of the mute case. Its cause was not measured and neither one-case instrumented run above reproduced the stop. B added only a delay and passed. C and D each backdated the start time recorded by the tap and the check caught both. All four ran before the settle wait existed and each was a single boot.

One full 28-case run of the ARM64 guest with the reachable-offset check and the settle wait passed in 152.2 s. All 28 cases closed and passed, the guest powered down, the log shows no panic and no `InputClosed`, and the unmodified `tools/player-loop/ci/test-check.sh` accepted its saved report and rejected all 17 altered reports. This was one boot. It is not evidence of stability and does not show that the stop in A is gone.

Three more full 28-case runs followed with the same test agent, SHA-256 `9b8ccc6f…`. Each was a fresh boot and was run once. They took 155.4, 171.0 and 148.7 s of wall time, against 152.2 s for the earlier pass. In each run all 28 cases closed and passed, the guest powered down, the log shows no panic and no `InputClosed`, and the unmodified `tools/player-loop/ci/test-check.sh` accepted its saved report and rejected all 17 altered reports. The series was declared before the first boot, with no retry and no replacement run. The run script differed from the stock `tools/player-loop/ci/run.sh` only by `--pull never`, a container id file and `nice -n 19` before the timeout and QEMU. The `voice_input.rs`, `ring_interrupt.rs` and `ring_wake.rs` of the agent matched those of `01074f8`. It is not a build of `ca32f9c` and still has the fixed 50 ms sleep in the timed Noise test. The four passes of this one agent give no failure rate and show no stability. They do not show that the stop in A is gone. The wall times include work outside QEMU, so the margin of the guest to its 180 s timeout is not known.


### ALSA identity and cleanup


The backend verifies the card and PCM identity before opening and again before starting. It refuses software conversion and checks the installed hardware parameters, monotonic timestamps and readiness threshold. The UL9 identifiers come from driver source. Hardware identity, timing and physical mute evidence still need measurement before enabling any caller.

The unit tests of the backend (`voice-input/src/alsa/tests.rs`) define every `snd_*` function the crate calls, so the test binary needs libasound only to satisfy the linker and never loads it. One test records each call of a successful start and then repeats the start once per call with that call failing. Others cover null handles, a changed identity at each check, refused parameters and failures of start, halt and close. Every case requires the original error, one halt at most after a start attempt, one close of an opened PCM after everything else is freed, and no use of a released handle. They show the order and completeness of the cleanup in the crate. They say nothing about what the real library or a driver does.

The status tests use a private clock advancing by one 20 ms period per query. On the first or third read the fake writes a marker across the destination before returning an overrun, a temporary or permanent I/O error, zero frames, a short count or an oversized count. The tests require silence in the entire destination, no retry and the original read error even when halt fails. Only unit tests substitute this clock. The guest still checks timestamps against the real monotonic clock.

## Six-channel capture and encrypted voice in ARM64 QEMU

The opt-in agent tests use a virtual ALSA card and generated audio. The guest has no network adapter, physical sound card or microphone. A local Rust Noise client takes the role of the Assist client. The switch is simulated throughout. `timed_gate`, `encrypted_ul9_timed_gate`, `encrypted_ul9_timed_mute`, `encrypted_ul9_timed_wake` and the four `ul9_timed_ring_*` cases use the guest monotonic clock and raw ALSA period timestamps. `encrypted_ul9_periods`, `encrypted_ul9_delayed_mute`, `encrypted_ul9_overrun`, `encrypted_ul9_missed_period` and the three `agent_cli_voice_*` cases use stepped input time. The [Home Assistant Core checks](#with-a-real-home-assistant-core) run separately.

The test opens the nonblocking capture substream on the single verified Loopback card. It checks the kernel's installed parameters for six interleaved S32_LE channels at 96000 Hz, 1920 frames per period and 7680 frames per buffer. It starts capture explicitly, uses the library reader with an 80 ms readiness timeout and requires each read to return a whole period. A writer feeds generated data through aplay on the paired playback substream. A leading marker identifies the first payload frame. The test reassembles 1920-frame blocks across read boundaries and checks every byte against the source before delivery.

Before each read the lab checks the ALSA running state and reads the monotonic trigger and status times. It compares elapsed time with the sum of frames already read and frames available, divided by 96000. This counts queued frames even when the reader falls behind. Status age, absolute timing error and the change in timing error each have a 5 ms limit. The reader clears the destination on failure and refuses subsequent reads. This check measures PCM continuity. It cannot establish when an ADC sampled the audio.

The library reader returns the time at the end of the raw period only after an exact read. At 96 kHz, subtract `(avail - period) × 31250 / 3` ns from the ALSA status time to account for newer frames still queued. Reject a result at or before the trigger. Round down to whole nanoseconds. The uncertainty is the smallest whole-nanosecond radius covering both the unrounded estimate and the trigger plus the nominal duration of all frames read so far. This measures agreement between two estimates under the same rate assumption. It gives no bound on hardware latency. The marker can split a raw period, so these times do not directly date the reassembled payload blocks.

| Test | Evidence |
| --- | --- |
| `encrypted_ul9_timed_wake` | The detector must start a run from synthetic speech. The Noise request must name the phrase and the audio must include the complete following command. |
| `encrypted_ul9_timed_mute` | The report arrives 250 ms after a simulated press. Both the transmitted frames and the discarded queue must stay within the pre-press reference. |
| `encrypted_ul9_timed_gate` | Raw periods and ALSA timestamps drive the agent while a Noise client receives voice. Lost switch events must abort the run and block restart. |
| `timed_gate` | The unaligned raw periods go straight to the input with their ALSA end times and uncertainties. A reader pause until 50 ms after the capture end of period 11 must preserve the session. A simulated switch event loss must close it. |
| `delayed_capture` | After a 50 ms delay the reader catches up with at least two periods queued. Six reads succeed. Relative to the first read, each end time agrees with the expected multiple of 20 ms within the sum of the two uncertainties. |
| `missed_period` | A separate read consumes one period outside the tracker. The next two calls return the latched pointer clock fault and clear the buffer. |
| `encrypted_ul9_missed_period` | After the payload, a separate read consumes one period while the voice session is streaming. The next check detects the jump. The test passes the fault to the input, verifies the client received only a matching prefix without an end marker and checks that unknown mute blocks a restart. |
| `six_channel_order` | All 2304000 bytes of a one-second counter pattern agree, including low bits and slot order. |
| `capture_overrun` | A 300 ms pause produces an overrun reported as `Fault::Xrun`. The failed read returns a cleared buffer. |
| `encrypted_ul9_overrun` | The agent processes blocks during capture. A separate client receives audio and answers pings. A 160 ms pause after the payload produces `Fault::Xrun` while the session is streaming. The test passes the fault to the same capture handler as the console xrun. The input closes, the run aborts without an end marker and the next start is refused with unknown mute state. All received frames match the separately decimated first channel. |
| `encrypted_ul9_delayed_mute` | A simulated press is reported 250 ms late during live loopback delivery. The receiver checks the audio against a reference truncated before the press. The test accounts for every queued sample, checks refusal while muted and compares the first three frames of a fresh run against a different signal. |
| `encrypted_ul9_periods` | A one-second capture of six distinct signals is replayed through 86 uneven periods. The client receives 31 full frames and an end marker. The 15872 samples match the first channel after the 120-sample offset. Eight samples remain short of another frame. Separate replays with a cut frame and a 4800-frame gap abort the run and discard queued audio. |

Before the delayed mute case was added, three boots passed all seven tests. Both missed-period checks detected a timing step on each boot. The largest absolute timing error among accepted observations was 3791904 ns. Both PCM substreams were closed after each test. In the overrun case the agent had sent 19 or 20 frames by the last payload block and the client received 20 before the abort. An earlier test allowed the client to time out first. The current test checks the phase immediately before handling the error. The replay uses the same decimator implementation for the reference and the pipeline. The separate Python comparison above checks the filter independently.

The test executable SHA-256 was `3dd22dd6b9995226cac156ab2100d0a57b0667027fd66086e822396b5f396fa7`. The [diagnostic player kernel](player-loop.md) was `c387ac529ff20a9f57f6db7d6a0414869b452e56c2bf952a462755e5fbf97cbd`. Missing and duplicate UL9 opt-ins both failed before opening capture.

### Shared reader verification

On 20 December 2026 the HP host ran the 17 scripted PCM tests natively and under ARM64 user-mode emulation. They include backend failures on both the first and third periods, incomplete transfers that have already filled the destination, a failed halt after an earlier error, and rejection of further reads. The host agent tests exercised the same fault types with the wake listener and with a streaming Noise client.

In an isolated ARM64 guest on the diagnostic kernel above, all twelve cases in the table passed with test executable SHA-256 `f16c7b17169a5ed8993ef61d8da7d2fb4293849cc7eb30dd4efd7bd336cbdffe`. Both substreams were closed after each case. Across 3148 accepted periods the peak availability was 5760 frames and the largest absolute timing residual was 4059360 ns. The overrun and missed-period runs each delivered twenty frames to the client before aborting. The delayed switch case delivered fifteen frames and discarded 357 samples. The wake run transmitted source frames 216720 to 351888 (exclusive), covering the complete command from 240000 to 304428 (exclusive). All audio came from the generator or the synthetic clips below.

### Delayed mute during encrypted capture

The test schedules a simulated press after 30 aligned periods. The switch simulator adds an offset within the next period. The source continues playing all six generated signals through the virtual sound card. This exercises the software gate even if the sound card keeps supplying audio. The comparison uses the actual simulated press position, including that offset. Only source frames strictly before the press enter the reference decimator.

In three boots of the eight-test suite, the press fell at source frame 58722 and its report at 82722. The gate closed during period 44. The first 43 periods made 8037 samples available after the start offset. The client received 15 complete frames of 512 samples with no end marker. The input discarded the remaining 357 samples. The test allows a slower sender to deliver a shorter matching prefix and requires the discard count to increase accordingly.

After release the gate took 25440 source frames (265 ms) to reopen. The client received no new request until an explicit start. For this second run the test replays the generated bytes with the second channel moved into the first slot and checks all three requested frames and the end marker. This replay bypasses ALSA. Both PCM substreams were closed after each test. The test executable SHA-256 was `969283e58659baf490119d2ab20316fe24b549f14297c6d3b904731d29502eeb`.

A separate negative control assumed zero switch latency while retaining the same 250 ms delay in the simulated event. The agent reported 23 frames sent and the test rejected the queue because it extended beyond the pre-press reference. These results depend on the assumed latency and simulated capture times. They cannot establish a safe bound for the physical switch.

### Raw capture timing at the input gate

`timed_gate` feeds the virtual card continuously with a different nonzero level on each of the six channels. A run of zeros on every microphone would trigger the existing cut detector. The reader allows up to 1100 periods (22 seconds) to qualify the sample rate and open the gate. Every attempt to start while closed must fail. This allowance covers the time needed to distinguish clock drift from the initial timestamp uncertainty at the existing 500 ppm limit.

With the 250 ms switch latency profile, even a one-sample read must remain pending for the first 17 periods (340 ms). After the reader catches up, all 512 samples of the first frame must equal 8192, the expected channel-zero level. A simulated `SYN_DROPPED` must then prevent the next callback, discard queued samples, invalidate the session and refuse an immediate restart. The test stops at the local tap. It does not measure a physical switch or date the audio sent over Noise.

After period 11 the reader waits until 50 ms after the capture end of that period, so the time spent reading and checking it counts toward the pause. A fixed 50 ms sleep before reading period 12 started after that work and added to the stall. The virtual card buffers 80 ms, so a stall above that overruns it.

Three guest boots compared the two forms, each run once with no retry and with the criteria written before the builds. Runs 1 and 2 ran only `timed_gate` and both added a private marker that prints the period of a failing read and then resumes the unwind. Run 1 kept the fixed sleep and added a 35 ms sleep before it. It failed with `Xrun` and the marker named period 12 exactly. The run took 15.2 s of wall time. Run 2 used the wait and added the same 35 ms sleep after period 11, before the wait. It passed in 13.1 s of wall time. The added sleep and the marker are not part of the committed test.

Run 3 used the clean candidate, agent SHA-256 `a5aae095…`, with no added sleep or marker, in a full 28-case boot. The first 26 cases in the guest order closed and passed, including `timed_gate` as the tenth, and the 180 s timeout then terminated QEMU. The prediction of a complete pass was missed and the run gave no complete verdict. The unmodified `check.sh` rejected the log as incomplete, with 26 closed cases, no pass marker and no power-down line. The altered-report checks were not run. A separate fresh boot of the same binary that listed only `agent_cli_voice_reconnect` and `agent_ul9_admission` passed both in 7.1 s of wall time. It is not a full pass.

At the reported precision `timed_gate` took 11.34 s in run 3 and 2.58 s in the full run of agent `235087d2…` ([record](#timed-capture-over-noise)), a different binary. The warmup counter printed by the test, the periods read before the loop with the changed wait, was 513 in run 3 and 75 in the other run. The difference of 438 periods of 20 ms is 8.76 s, the same as the difference of the case times. Five other timed cases differed by more than 7 s, in both directions. Each figure comes from one boot, and neither the cause of the longer warmup nor stability is established.

### Timed capture over Noise

`encrypted_ul9_timed_gate` cycles a one-second signal with different tones and noise on six channels. After the input opens, the agent starts a run and processes 52 raw periods. The reader sleeps until 50 ms after the capture end of period 31, so time spent reading and delivering that period counts toward the pause. The agent must send no frames in the first 17 periods and at least ten by period 39. Losing switch events on period 53 must set mute to unknown, abort without an audio end marker and refuse a new run.

The test compares every captured byte in those 52 periods with the cyclic source. It decimates channel zero separately and locates the first transmitted sample using the received frame count, discarded queue length and filter delay. That offset must lie in the discrete union of the offsets that the skip policy gives for every start between clock readings bracketing the start call, using each period's earliest estimated end. The client must receive the corresponding contiguous sequence of complete frames, byte for byte. The number of frames depends on scheduling. This check uses a local Rust client, a synthetic switch and the virtual card.

The wait after period 31 replaced a fixed 50 ms sleep before period 32. The fixed sleep began after the loop had read and delivered period 31, so any time spent there added to the stall. Three guest boots on `ca32f9c` compared the two forms. Each arm was built and run once with no retry, and the predictions and pass criteria were written before any build or guest run. All three boots used the run script of the series above, which differs from the stock `run.sh` by `--pull never`, a container id file and `nice -n 19` before the timeout and QEMU. The two single-case boots also listed one case and dropped the final full-suite `test-check.sh` call, so the guest markers decide their results even when the outer exit status is 0. Only the full run used the unchanged 28 case names and the unmodified checker.

The virtual card has periods of 1920 frames, which are 20 ms at 96 kHz, and a buffer of 7680 frames or 80 ms. The assertion on the peak number of available frames needs a reader stall of at least 40 ms. A stall above 80 ms overruns the buffer. Call c the time from the capture end of period 31 until the loop reaches the sleep. The fixed sleep then stalls the reader for about c + 50 ms and the wait for about the larger of 50 ms and c. The value of c was not measured and was assumed to be small. Both forms keep the same assertions on the backlog, the same 80 ms buffer and the same 100 ms limit on the age of a switch reading.

Arm S kept the fixed sleep and added a 35 ms sleep right before it. Arm B used the wait and added the same 35 ms sleep right before the wait. Arm C used the wait with no added delay. S was predicted to fail with `Xrun`, because 35 + 50 = 85 ms is more than the 80 ms buffer for any c. B was predicted to pass, because its stall of about 50 ms leaves the bounds only if c exceeds 45 ms. C was predicted to pass a full 28-case run.

Run 1 used arm S with only `encrypted_ul9_timed_gate`. It failed after 11.1 s with a panic from `Xrun` at the `unwrap` of the shared reader helper in `tools/player-loop/src/ul9.rs`. Every period reads through that helper, so the period that overran is not identified. The failure matched the prediction, but the literal criteria did not, because they required one closed case and none was recorded. The guest init prints `ALOOP-CLOSED` only after the test passes and both ALSA substreams read closed, so a failed test prints none. The log held one `ALOOP-FAIL` while the outer exit status of the run was 0.

Run 2 used arm B with the same single case and passed in 8.1 s. Run 3 used arm C in a full 28-case run. All 28 cases closed and passed, the guest powered down, the log shows no panic, and the unmodified checker accepted its saved report and rejected all 17 altered reports. The agent had SHA-256 `235087d2…`. The wrapper measured 175.5 s of wall time against the unchanged 180 s QEMU timeout. That time includes work outside QEMU, so the margin of the guest is not known.

Each condition is one boot. Runs 1 and 2 show that an added 35 ms delay before the fixed sleep ended the single-case test with an overrun and that the same delay before the wait did not. They do not identify the cause of earlier delays, measure reliability or involve hardware. Run 3 is one more pass of the changed test and is not evidence of stability.

### Wake phrase and command on the guest clock

`encrypted_ul9_timed_wake` plays a four-second loop through the virtual card. Channel zero carries synthetic “Okay Nabu” at 1 s and “lights on” at 2.5 s, linearly interpolated from 16 to 96 kHz. All six channels carry low-level generated noise. Once the input opens, the test allows two cycles for the pinned detector to start a run. It never issues a manual start for that run. The local Noise client checks the complete request including the phrase and voice activity detection flag.

The test captures 89 more periods before simulating switch event loss. It checks the raw stream, start offset, abort and every received frame as above. In this case the clock readings bracket the call delivering the period that triggered detection. The transmitted interval must exclude the wake phrase, include the entire command with room for the decimation filter and have a peak above 1000 in the command. This tests the synthetic fixture and a Rust client. It cannot establish recognition rates on an Echo or whether Home Assistant understood the command.

### Delayed mute on the guest clock

`encrypted_ul9_timed_mute` uses the same stream and records the guest monotonic time immediately after period 39. The simulated switch schedules a mute report 250 ms later. Audio continues on the virtual card. After eleven more periods the reader waits until at least 5 ms past the scheduled report. The first poll starting after the report must close the input, set mute to on and abort the run. The test continues through period 56 to check that mute holds. In the separate event-loss case, the next polls must instead show a closed gate settling with unknown mute.

For the comparison, take only consecutive whole periods whose end time plus uncertainty is at or before the press. Decimate that prefix separately, then check every frame received over Noise against it. The offset plus all received and discarded samples must fit within that prefix. This is a conservative boundary for the virtual clock model. The switch is simulated independently of the generated signal.

In a negative control the switch reported after 450 ms while the policy still assumed 250 ms. The reader waited after 21 more periods instead of eleven. The queue extended to sample count 13598 against a safe prefix of 12480. Even the 25 transmitted frames alone contained 12800 samples. This demonstrates that exceeding the assumed latency can expose audio. No physical latency bound has been measured.

### ARM64 capture in CI

The [voice-input workflow](../.github/workflows/voice-input.yml) runs [seven UL9 safety checks, twelve capture cases, four timed ring cases, agent playback, voice interruption, Assist answer playback, reconnection with local wake detection and physical input admission](../tools/player-loop/ci/cases) in a single disposable ARM64 QEMU guest. The job also supports manual dispatch. The host builds the simulation and UL9 executables separately with the Rust musl target and ARM64 Alpine libraries. The Alpine image is pinned by digest. Package revisions come from the signed Alpine 3.22 repositories and can change. The guest uses generated clips, a pinned model, virtual ALSA and loopback networking only.

Linux 6.12.120 runs at 250 Hz. The job checks the stock driver hash and mounts a separate copy with the [diagnostic drain fix](player-loop.md#a-separate-linux-loopback-defect) over the source file for this build only. An initial run with the stock driver failed the trailing silence assertion in `six_channel_order`. The shipped kernel and source tree are unchanged.

Each exact test must run once and leave both ALSA substreams closed. The host checks all 36 results in order, the final marker and power down, then verifies rejection of seventeen altered reports. A timeout or any unexpected failure stops the job. Inspect the serial output for the failing test. The guest does not test the physical mute switch, the board clock, the production root filesystem or Home Assistant Core. The four timed ring cases script every ring transfer and drive no LED.

The default `sh tools/player-loop/ci/run.sh` boots all 36 cases once under a single 180 s timeout. The eight [speaker cases](announcements.md#the-speaker-output) made that too tight, so the workflow calls the split form. `sh tools/player-loop/ci/run.sh --split` runs three sequential and independent boots of cases 1 to 18, 19 to 21 and 22 to 36, each under its own 180 s timeout. It makes no retries and the groups share no guest state. Each boot writes its own log, and `test-check.sh --split` takes the three logs in that order. Together they must hold the 36 cases once each in list order, and each log needs its own pass marker and power down line. The split checker rejects 30 effective mutations from the 17 patterns, since a pattern that changes no log is an error, and 6 structural alterations, one injected failure marker and one dropped final result and closed line pair in each log. It also rejects reordered, missing and extra logs and accepts intact copies of every log. The single mode still rejects 17 altered reports and 2 structural alterations and prints its earlier phrase.

On 21 December 2026 the `--split` wrapper itself ran once on the HP host with test agent `a5aae095…`. It ran under `nice` 19 with a shim that gave each Docker call a unique cidfile and `--pull never`. The wrapper took 168.4 s of wall time and the three guest boots took 51.1, 44.1 and 72.2 s of Docker time. They closed 18, 3 and 7 cases, all passed and each guest powered down. An earlier manual split of three boots with the same agent is a different run from the wrapper. The final checker adds copied-path controls, which require intact copies of the logs to be accepted. It was replayed on the saved logs of both splits and accepted each set with the split phrase. It also accepted the saved full log of the timed wait run with the earlier phrase and rejected the incomplete 26-case log of run 3. The run 3 timeout stays a missed prediction. These are simulated records with one boot per group and show no hardware behavior or stability.


### Replay in the disposable guest

Follow the [player lab](player-loop.md) for the isolated ARM64 guest and the Buildroot host and sysroot. Include the stock ALSA configuration, libasound, aplay and BusyBox. Use the diagnostic kernel with no passthrough devices, `-nic none`, only loopback up and exactly one of each kernel argument `opendot.player_loop=1` and `opendot.ul9_loop=1`. On shared kernels built with `CONFIG_DUMMY=y`, add `dummy.numdummies=0` so that `lo` is the only network interface. Build from the repository root.

```sh
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER="$HOST/bin/aarch64-linux-gcc"
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="--cfg opendot_aloop -Ctarget-feature=-crt-static -Clink-arg=--sysroot=$SYSROOT"
cargo test --locked --target aarch64-unknown-linux-musl --release --no-run \
    -p opendot-agent --bin opendot-agent --features announce,simulated-voice-input
```

Copy the reported test executable to the disposable guest as `/test-agent`. Inside that guest run the following checks with a writable tmpfs on `/tmp`.

```sh
set -eu
for t in voice_input::tests::encrypted_ul9_timed_mute voice_input::tests::encrypted_ul9_timed_gate encrypted_loop::ul9::timed_gate encrypted_loop::ul9::delayed_capture encrypted_loop::ul9::missed_period \
    encrypted_loop::ul9::capture_overrun encrypted_loop::ul9::six_channel_order \
    voice_input::tests::encrypted_ul9_overrun voice_input::tests::encrypted_ul9_missed_period \
    voice_input::tests::encrypted_ul9_periods voice_input::tests::encrypted_ul9_delayed_mute
do
    /test-agent --exact "$t" --ignored --nocapture --test-threads=1 >/tmp/report 2>/tmp/errors || { cat /tmp/report /tmp/errors; exit 1; }
    cat /tmp/report /tmp/errors
    /bin/busybox grep -q '^test result: ok. 1 passed; 0 failed' /tmp/report
    [ "$(cat /proc/asound/card0/pcm0p/sub0/status)" = closed ]
    [ "$(cat /proc/asound/card0/pcm1c/sub0/status)" = closed ]
done
```

For the additional wake test, use the [pinned Okay Nabu model](wake-word.md#engine-and-models). Generate the two short clips on the host with flite and SoX.

```sh
set -eu
for clip in word command; do
    phrase="okay nabu"
    if [ "$clip" = command ]; then phrase="lights on"; fi
    flite -voice slt -t "$phrase" -o "$clip.wav"
    sox -R "$clip.wav" -r 16000 -c 1 -b 16 -t raw "$clip.pcm" gain -n -6 silence 1 0.01 0.5% reverse silence 1 0.01 0.5% reverse
done
```

Include the model and both clips only in the disposable guest. Run there under the same isolation as above.

```sh
export OPENDOT_WAKE_WORD_MODEL=/okay_nabu.tflite
export OPENDOT_WAKE_WORD_SPEECH=/word.pcm
export OPENDOT_WAKE_WORD_COMMAND=/command.pcm
/test-agent --exact voice_input::tests::encrypted_ul9_timed_wake --ignored --nocapture --test-threads=1
```

The test helper is excluded from normal binaries. It provides no evidence about physical microphone wiring, sampling time, mute latency or the hardware's overrun behaviour.

### Repeated runs on the shared diagnostic kernel

On 20 December 2026 the 27-case suite started ten times in the isolated guest on the shared diagnostic kernel with `dummy.numdummies=0`. Four runs passed. Each ran all 27 cases, closed both ALSA substreams after every case, reached the final marker and power down, and had the host checker reject all sixteen altered reports.

Six runs failed. Each stopped at the failing case with an unwrapped capture error: five times `Xrun` and once `Clock(StaleStatus)`.

| Case | Failed runs | Error |
|---|---:|---|
| `voice_input::tests::encrypted_ul9_timed_gate` | 1 | `Xrun` |
| `voice_input::tests::ring_wake::ul9_timed_ring_wake` | 3 | `Xrun` twice, `Clock(StaleStatus)` once |
| `voice_input::tests::ring_interrupt::ul9_timed_ring_failure` | 2 | `Xrun` |

The earlier diagnostic kernel served as a control in four runs. Two passed all 27 cases. The other two failed with `Xrun` in `encrypted_loop::ul9::six_channel_order` and `voice_input::tests::encrypted_ul9_timed_gate`, the same failure family.

Other QEMU guests were present on the host during most recorded trials. Passes and failures occurred with and without them, and the sample is too small to relate them. The results identify no cause. They do not show that the shared kernel or `dummy.numdummies=0` changed or resolved the intermittent `Xrun`. The earlier single-run results above remain valid records of those runs. A single pass is not evidence of stability on this host. The [mixer check](player-loop.md#shared-diagnostic-kernel) passed once on the same kernel.

A controlled four-run experiment looked at the timing of the 50 ms sleep after blue confirmation. Each run was one boot of the isolated guest with only `ul9_timed_ring_wake`, with all assertions and buffers unchanged. There was one sample per condition and no repeats. The sleep either stayed fixed at 50 ms or ended 60 ms after the capture end of the seventh period of the blue delay. A 35 ms sleep was either absent or injected after that period's read and before the monitor step that returns `Show`.

| Sleep | Injected | Result |
|---|---|---|
| Fixed 50 ms | none | pass |
| Seventh period end + 60 ms | none | pass |
| Fixed 50 ms | 35 ms | `Xrun` at the wait of the first read after blue |
| Seventh period end + 60 ms | 35 ms | pass |

Only the fixed sleep with the injection produced an `Xrun`. There the sleep began 44.6 ms after the last capture end and finished 94.9 ms after it, against 60.4 ms with the deadline. The runs show the effect of a deliberately injected delay. They do not identify the cause of the earlier delay and do not measure reliability.

### Runs for v1.0 on a busy and a quiet host

On 24 December 2026 the 35 cases ran on `799b3ab6` in the split form of the `aloop` job (18, 3 and 14 cases, one boot each). The case `agent_cli_voice_handoff` had expected plain media to end with a voice run and was corrected in `f762b95a`; the programs did not change.

| Host | Complete runs | Passed |
|---|---:|---:|
| Busy: other builds and trainings ran. The mean load was recorded in the last four runs, 7.1 to 9.0 on 14 CPUs | 9 | 0 |
| Quiet: load below 4 at the start, mean load 1.1 to 2.5 | 3 | 3 |

The first busy run failed only at the uncorrected handoff case. The other eight failed in the real-time cases: mostly `Xrun`, further `Clock(StaleStatus)`, `Clock(Step)`, once `Closed(Clock)` instead of `Closed(Switch(EventsLost))`, and once in `ul9_timed_ring_wake` an extra stop message after the input had closed.

A control with a rule fixed before the first boot compared `799b3ab6` with `f1e24823`, whose 28 cases had passed. The nine real-time cases ran six times on each commit, one case per boot, the two commits one after the other on the same busy host. Each commit failed 4 of 54 boots (Fisher p = 1.0):

| Error | `799b3ab6` | `f1e24823` |
|---|---:|---:|
| `Xrun` | 4 | 2 |
| `Clock(Step)` | 0 | 1 |
| `Closed(Clock)` instead of `Closed(Switch(EventsLost))` | 0 | 1 |

This fits a host that takes the CPU from the guest for longer than the test allows, and shows no regression between the two commits. It does not prove that there is none: with so few failures a small difference stays invisible, and the extra stop message was seen once on `799b3ab6` and never on `f1e24823`. No limit was changed and no failed run was repeated in place of its result. Start this job on a quiet host; how it behaves on the runners of GitHub is not known.

### Integrated tree on a shared machine

On 22 December 2026 the 35 cases ran on the integrated tree at `b2b5833` (test executables `14004165...` for the agent and `9a97d98b...` for `voice-input`) on a machine with other builds running, load 6 to 15 on average. **No run passed the whole suite.** It counts as not passed.

The control was the build of `1212ca8`, before the four branches were merged, with the same guest kernel, guest files and speech.

| Run | Integrated tree | `1212ca8` |
|---|---|---|
| `run.sh --split`, alternating | 0 of 5 complete | 1 of 5 complete |
| `run.sh --split`, earlier runs without a control | 0 of 5 complete | not run |
| `ul9_timed_ring_failure` alone, alternating | 3 of 3 | 2 of 3 |
| The 11 cases that never passed above, one per guest | 11 of 11, first attempt | not run |

- Each guest stops at its first failure. The failures moved between cases and were `Xrun`, `Clock(StaleStatus)`, `Clock(Step)` and `Clock(Residual)` in both builds, the last three from the reader's own check of the virtual card's clock.
- `ul9_timed_ring_failure` failed in 9 of the 10 `--split` runs on the integrated tree and in 2 of 5 on the control. Alone it passes in both, so it is no fixed defect. These few runs do not exclude that the integrated build is more sensitive to timing.
- Every one of the 35 cases passed at least once on the integrated tree. This is weaker than one complete run. The `aloop` job in CI on a quiet runner still has to give one.
- QEMU's `-icount` was meant to take the load of the machine out of the comparison and gave no result. With `shift=0,sleep=off` a run of the suite reached its limit of 1500 s after 7 of 35 cases, all passed, and was stopped there. With `shift=2` the single case reached its limit of 120 s twice in each build.

## Limits

- The switch and its latency are simulated. Only the eight timed checks (`timed_gate`, `encrypted_ul9_timed_gate`, `encrypted_ul9_timed_mute`, `encrypted_ul9_timed_wake` and the four `ul9_timed_ring_*` cases) use ALSA timestamps at the input. The real latency has to be measured before any hardware source is considered.
- A pulse shorter than the driver's debounce produces no event and cannot be noticed.
- The capture timestamps are trusted. A source that reports them too early or too late by less than the gate's 5 ms tolerance is not noticed; the start of a run leaves these 5 ms out.
- QEMU user mode shows that the AArch64 code gives the same samples, not how fast the Echo's CPU is.
- Audio lags by the retention: 350 ms with the 250 ms profile. A run cannot start again for at least 250 ms after the last one.
- A client that takes more than about 1.35 s to accept a run loses it: the queue of 1 s fills, 350 ms after the capture because of the retention, and the input closes.
- `Input::period` is tested on generated periods only. How the real device delivers them is open ([Interleaved periods](#interleaved-periods)).
- Which microphone to use, gain and echo cancellation are open.
- The `core` job in `voice-input.yml` runs Home Assistant Core with `simulated-ul9:stepped` and `simulated-ul9:age50:stepped`. Both exercise lost events, unplugging, a capture overrun, a clock gap, a short mute pulse and reconnection. The 600 ms control deliberately exceeds the assumed mute latency. Real-time Core runs remain manual.
