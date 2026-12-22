# Timers, their sounds and the ring countdown

The voice satellite keeps the timers that Home Assistant's Assist starts on it ("set a five minute timer for pizza"). It counts them down by itself, rings when one ends, shows the last minutes on the LED ring and can keep them over a restart.

**Off by default.** Without `--timers` the agent does not advertise the feature and ignores the messages, so Assist answers that the device has no timers. Everything here was tested with simulated outputs, rings and inputs and an isolated Home Assistant. No Echo was contacted and nothing was played on a speaker.

```sh
opendot-agent serve --encryption-key-file KEY --voice ul9 --timers memory
opendot-agent serve --encryption-key-file KEY --voice ul9 --timers /data/opendot/timers.json
```

| Option | Meaning |
|---|---|
| `--timers memory` | keeps timers in memory; they are gone after a restart |
| `--timers FILE` | also saves them in this file ([State file](#state-file)); an unusable path is logged and the timers work in memory. A value without a file name, such as `/`, is an error and the agent does not start |
| `--playback-disabled` | takes no value and wins over `--announce-source`: no player is built, so there is no sound of any kind, and timers still count, light the ring and can be dismissed |

`--timers` needs `--voice`. Sounds need a build with an output (`announce`) and `--announce-source`. Without them the agent logs `without sounds` and a finished timer shows on the ring only. The service of the image, which runs `serve` with the `satellite` feature, does not pass these options yet, and `serve-ul9` has no timers.

There are no wall-clock alarms ("wake me at seven"). Home Assistant 2026.12.2 has no such message for a satellite. In this document an alarm is the ringing of a finished timer.

## Protocol

Checked against Home Assistant 2026.12.2 and the aioesphomeapi 46.30.0 it pins. With `--timers`, `DeviceInfoResponse` field 17 also carries `TIMERS` (8). Home Assistant then creates the entity `timer_list` for the device and sends message 115, `VoiceAssistantTimerEventResponse`:

| Field | Meaning | Rule here |
|---|---|---|
| 1 `event_type` | 0 started, 1 updated, 2 cancelled, 3 finished | another value is refused |
| 2 `timer_id` | Home Assistant's identifier | 1–64 bytes, otherwise refused |
| 3 `name` | may be empty | control characters removed, cut to 64 characters |
| 4 `total_seconds`, 5 `seconds_left` | whole seconds | the total is never below the time left |
| 6 `is_active` | false while paused | |

A refused event is logged and changes nothing. A message that is not valid protobuf closes the connection, as with every other voice message. The agent sends nothing back, because the protocol has no message for it: **a dismissal on the device does not reach Home Assistant**, which already counts the timer as finished.

| Event | Effect |
|---|---|
| started | adds the timer, or replaces the one with this identifier; short rising cue |
| updated | changes time, name or pause. An unknown timer is added, and a finished one comes back if it has time left |
| cancelled | removes the timer with a falling cue, or silences it if it already rings |
| finished | rings, also for a timer the agent did not know. One that already rang here does not ring twice |

At most 32 timers count and 32 ring. The last 64 ended identifiers are remembered, which is how a late *finished* is recognised.

**Without Home Assistant.** Each timer has a deadline on the monotonic clock (`Instant`), so a change of the wall clock, a lost Wi-Fi or a restart of Home Assistant does not move it, and the agent rings on its own at the deadline. Home Assistant sends no events while the device is away and does not repeat them later. A timer paused, extended or cancelled in Home Assistant during that time keeps its old deadline on the device. This cannot be repaired on this side of the protocol. `CLOCK_MONOTONIC` stands still in system suspend, which OpenDot does not use.

## Sounds

`agent/src/chime.rs` computes every sound from sine partials when it is needed. No recording, sample or melody of Amazon or anyone else is used or shipped.

| Sound | When | Notes | Length |
|---|---|---|---|
| acknowledge | the wake word, the Action button or a console command silences a timer | E5 B5 | 0.41 s |
| started | a timer starts | D5 A5 | 0.49 s |
| cancelled | a running or paused timer is cancelled | F♯5 B4 | 0.56 s |
| finished | a timer rings | A4 D5 F♯5 E5 A5 with D5 | 2.61 s |

There is no sound when Assist starts to listen, because the input is open then and an output never plays into an open input. So the acknowledge sound belongs to dismissals only.

The melody repeats 3.5 s after its end and gets louder with each pass: −24, −20, −16, −12, −9 and then −6 dBFS. The cues peak at −18 dBFS. While a timer rings there are no started or cancelled cues.

Limits that hold for every sample, before the volume and any later ceiling:

- The peak is at most 23197 of 32767, which is −3.0003 dBFS. The final clamp enforces it even if a level is changed by mistake.
- A second-order Butterworth high-pass at 100 Hz removes DC and rumble, and every sound starts and ends at zero.
- A sample that is not finite becomes zero, and filter state below 1e-20 is flushed to zero, so no subnormal numbers are computed.
- Generation is deterministic.

The sounds go through the same player and `Sink` as announcements, so the output volume, the output mute and, once `t3-hp/speaker-output` is merged, its −31 dBFS ceiling apply after these limits. **Volume 0 or a muted output therefore also silences a finished timer.**

What happens when the output is in use:

| Playing or active | Cue | Finished melody |
|---|---|---|
| media | dropped after 8 s (acknowledge: 2 s) | replaces the media, which does not resume |
| a spoken answer, an announcement or an Assist run | waits as above | waits up to 30 s from the time the pass is due, then replaces the speech |
| an open voice input | never | never, also after 30 s |

## Mute

The microphone mute switch is the privacy state of the device, and OpenDot treats it as "no lights, no sounds of its own". While it is on, or its state is unknown, a timer makes no sound and no light, and one that already sounds stops at once. The timers go on counting. A timer that ends meanwhile stays pending and rings after the unmute if its five minutes are not over.

This also means that everything that makes the mute state unknown keeps timers silent as long as it lasts: a fault of the mute input, a microphone that failed or is being reopened, the end of the console of a simulated input, and the time after a start until the switch has been read as off.

## Dismissal

One dismissal silences every timer that rings and leaves the running ones alone.

| Way | Works |
|---|---|
| Action button | with the mute off. The press only silences and starts no Assist run. If a run is active, the first press ends that run |
| wake word | with the mute off and Home Assistant connected, in the pauses of the melody, because the input is closed while the output plays |
| console `dismiss` or `stop` | always |
| `media_stop` of the media player | when the agent has a player: the action `media_player.media_stop` works at any time. A timer sound does not show as playing, so the stop button of a media card is usually not there |
| cancelling the timer in Home Assistant | for this one timer |
| muting the microphones | silences at once; an unmute within the five minutes makes it ring again |
| nobody | **each timer stops by itself after 5 minutes**, with sounds or without |

A top tap has no source on this branch. The accelerometer branch detects taps, and `Timers::dismiss` is the call it needs ([below](#integration-22)).

Two console commands are new. `timers` prints the counts and the light, for example `timers: 2 running, 0 paused, 1 ringing, ringing light`. `dismiss` silences, or answers `voice: refused, no timer rings`. Names never appear in the log, because they are what someone said.

## Ring

| Scene | Look |
|---|---|
| countdown | violet, RGB (160, 0, 255), for the running timer that ends first. All twelve modules at the start of a timer of up to 15 minutes, or when a longer one has 15 minutes left, then one less with each twelfth of that time and at least one until the end. Before the last 15 minutes the ring stays dark |
| ringing | the same violet breathing over eight steps of 200 ms, never fully dark |

If the order of the modules around the ring is not known, which holds for both chips today, the countdown lights all modules evenly and dims with the time left. Only a measured order removes one module at a time.

The priority is mute (dark), listening and thinking, error, speaking, ringing, countdown, idle. A change of the volume covers them for a moment as before. A scene is a function of the time alone, so a frame that comes late is skipped and nothing waits for a transfer. The scheduler does not know the ring; the ring worker asks for the light when it draws.

**The ring stays dark on a real Echo.** `approved()` in `agent/src/hardware_ring.rs` still returns `None` for both chips and this change does not touch it. A ceiling of 26 of 255 for the LP5036 is a [proposal awaiting Jakub's approval](peripherals.md#measurements-still-needed), so it is used only in the simulation, where every timer frame stays at or below it. Violet lights two channels per module, 24 in all, which is what that proposal counts as the brightest scene. The IS31FL3246 stays off.

## State file

Without `--timers FILE`, or when the file cannot be read or written, the timers work in memory. One log line says so, and another when saving works again. No failure of the file delays or stops a timer: a thread of its own writes it.

```json
{"version":1,"boot":"0b9c…","clock_ms":81234567,"wall_ms":1797940800000,
 "timers":[{"id":"01K…","name":"pizza","total_seconds":300,"remaining_ms":214000,"active":true}],
 "ringing":[{"id":"01K…","name":"","left_ms":290000}]}
```

| Field | Meaning |
|---|---|
| `version` | 1. Another version is ignored as a whole |
| `boot`, `clock_ms` | the kernel's boot identifier and the monotonic clock when it was saved |
| `wall_ms` | the wall clock, or `null` if it is before 2026, as on an Echo that has not learned the time |
| `timers` | `remaining_ms` was right at the time of saving; a paused timer keeps it |
| `ringing` | the time until the automatic stop |

The reader takes at most 32 KiB, four levels, exactly these fields without repetition, the limits of the protocol, unique identifiers and a time left within the duration. Anything else drops the whole file with `timers: the saved state is ignored, …`. It opens regular files only and follows no symbolic link in the last component. The writer creates `.NAME.new` with mode 0600, syncs, renames and syncs the directory, so a power cut leaves the old or the new state.

After a restart the time away is taken from the monotonic clock if the boot is the same, otherwise from the wall clocks. A timer that ended less than five minutes ago rings for the rest of that time; an older one is dropped and counted in the log.

**After a reboot without a clock the time away is unknown.** The Echo has no battery clock and starts in 1970. The running timers then continue from the saved time left, so they end late by the time the device was off, plus up to a minute after a power cut. A timer that was ringing gets the rest of its five minutes in the same way. The log says so. Ringing late was preferred to dropping a timer.

Changes are written at most once a second, and while a timer runs the file is refreshed every 60 s, because after a power cut the saved time left is all there is. This is a deliberate exception to "save only when a value changed" in the rules of the data partition. It writes nothing without a running timer, and a refresh is not repeated after a failed write.

## Verification

```sh
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
cargo clippy --locked --all-targets -p opendot-agent --all-features -- -D warnings
cargo test --locked
cargo test --locked -p opendot-agent --all-features
HA_PULL=never sh tools/ha-core-check.sh STATIC_X86_64_AGENT timers
HA_PULL=never sh tools/ha-core-check.sh STATIC_X86_64_AGENT timers-unattended
```

The unit and property tests cover overlapping timers, pause, resume and cancel, random event sequences, late looks, the double end by device and Home Assistant, the time limit, all sounds sample by sample, every light frame, all ways of dismissal, the mute, the state file with truncated and altered input, and restarts with and without a clock.

`tools/ha-core-timers-check.py` runs a stock Home Assistant Core 2026.12.2 and the static agent in one container with `--network none`. Assist sentences start, pause and cancel timers, the services of the timer list add and take time, resume, finish and remove them, and the simulated output is recorded: the two cues are compared by length and peak, the melody by the number of its sounds, rising peaks and the ceiling. The check also cuts the connection, restarts the agent and lets a timer ring unattended for five minutes.

Results of 22 December 2026 on an x86-64 machine, everything simulated, no Echo and no audible sound:

| Check | Result |
|---|---|
| `timers` | 141 checks passed. A timer that ended without Home Assistant rang 0.01 s late, one that ended after a kill and restart of the agent 0.02 s late |
| `timers-unattended` | 36 checks passed. The timer stopped by itself after five minutes, and no sample was above -3 dBFS |
| `announcements`, `simulated-lp5036`, `synthetic` | passed (277, 212 and 175 checks) |
| `cargo test --locked -p opendot-agent --all-features` | 591 passed, 7 ignored |

With the wake word model and a speech sample, one of the ignored tests, `the_wake_word_starts_a_run_in_the_simulated_satellite`, timed out on that machine. It does so on `b2609b8` too. The timing limits of the Core check need a machine that is not short of memory: two earlier runs timed out while the machine was swapping, with Home Assistant itself standing still.

## Integration 2/2

This branch, `t3-hp/timers-alarms-chimes`, is one commit series on `t3-hp/satellite-service` (`b2609b8`) and is meant to be merged after the output, sensor and data branches. Its files:

| Files | Change |
|---|---|
| `agent/src/timers.rs`, `timer_state.rs`, `chime.rs`, `tools/ha-core-timers-check.py`, this document | new |
| `agent/src/voice.rs`, `stop.rs` | feature flag, message 115, console, mute gate, dismissal, shutdown |
| `agent/src/announce.rs` | `Player` implements `Chimer`; a job has a part (speech, media, chime); `on_stop` |
| `agent/src/main.rs` | `--timers`, `--playback-disabled`, wiring |
| `agent/src/panel.rs`, `panel/owner.rs`, `ring_monitor.rs`, `satellite.rs`, `satellite/lights.rs`, `peripherals/src/scene.rs`, `peripherals/src/main.rs` | the two scenes |
| `tools/ha-core-check.sh`, `.github/workflows/voice-input.yml` | the two modes |

Test merges of 22 December 2026 (`git merge-tree`):

| Branch | Conflicts | Resolution |
|---|---|---|
| `integrated-v1-candidate` (`b2b5833`) | `agent/src/main.rs`, 4 hunks | keep `mod chime`, `keep_timers` and the new checks, and take the candidate's `media-output` conditions. Pass `speaker_ceiling` to `announcer` **inside** `if !playback_disabled` |
| `media-player-sink` (`c077496`) | `agent/src/announce.rs`, 5 hunks; `main.rs`; `tools/ha-core-check.sh` | keep `Desk` and add `on_stop` beside it. `stop` calls the observer first, before the state lock, then ends the deck. `chime` must be ported to the deck: a chime is neither a media track nor an announcement. `media_sources` goes inside `if !playback_disabled`. Keep both modes |
| `sensors-ha-entities` (`dbe8ac8`) | `main.rs`, one test table; `docs/home-assistant.md` | keep the rows and the paragraphs of both |
| `speaker-output` (`653141b`) | `main.rs`, `voice-input.yml` | as the candidate; keep both steps |
| `writable-data-partition` (`067f4ff`) | `README.md`, `tools/build-image.sh`, `tools/test-agent-image-https.sh` | the conflicts come from the base; the sentence about `--timers` in `README.md` merges by itself |
| `accelerometer` (`17e0df2`) | none | |

What remains to be connected, each with its own review:

1. **Speaker.** With `--output speaker` the chimes pass through its `Sink` and `--speaker-ceiling-dbfs`. Check that `--playback-disabled` and the device tree property `opendot,playback-enabled` both stay able to forbid sound, and that neither can allow what the other forbids.
2. **Data partition.** The launcher passes `--timers /data/opendot/timers.json` only when `$RUN/data-state` is `persistent`, otherwise `--timers memory`. The agent must be able to write in this 0700 directory. `opendot-data-save` is not used, because it accepts a fixed list of names.
3. **Top tap.** Add a `Dismissal` for it, treat it like the Action button (`needs_notice`), and let a tap that silences do nothing else.
4. **Ring.** Nothing to do here after an approval; `approved()` decides.
5. **Media.** Decide with the media player whether music should resume after a timer.
6. **Image.** Build the service with an output, then add the options to the launcher.

After the merge run the commands of [Verification](#verification) and the modes `announcements`, `media` and `simulated-lp5036` of `tools/ha-core-check.sh`, because they share the player and the ring.
