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

`--timers` needs `--voice`. Sounds need a build with an output (`announce`) and `--announce-source`. Without them the agent logs `without sounds` and a finished timer shows on the ring only. The service of the image, which runs `serve` with the `satellite` feature, does not pass `--timers` by itself, but the optional `/etc/opendot/satellite.args` ([satellite.md](satellite.md#extra-arguments)) can add it. `serve-ul9` has no timers.

**Before any image switches timers on,** two changes have to be merged: speech is fetched first and takes the output only with its first sound, so that no alarm is delayed and no speech is lost; and a wake word no longer dismisses a timer that nobody has noticed. Until then see the [known limits](#known-limit-speech-and-the-alarm).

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

With `--timers` the agent also lists a button, `Dismiss ringing timers and alarms` (object id `dismiss_ringing_timers_and_alarms`, key FNV-1 of it, icon `mdi:timer-off-outline`), with `ListEntitiesButtonResponse` (61). A press arrives as `ButtonCommandRequest` (62) with the key in field 1. A command with another key or a device in field 2 is ignored, and one that is not valid protobuf closes the connection.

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

The sounds go through the same player and `Sink` as announcements, so the output volume, the output mute and, with `--output speaker`, the speaker's ceiling (−31 dBFS unless `--speaker-ceiling-dbfs` sets another) apply after these limits. **Volume 0 or a muted output therefore also silences a finished timer.** The speaker output starts at volume 0, so after a restart of the agent a timer rings on the light only until someone sets a volume.

What happens when the output is in use:

| Playing or active | Cue | Finished melody |
|---|---|---|
| media that sounds | dropped after 8 s (acknowledge: 2 s) | fades the media out and plays. The media goes on where it stopped when the timer is dismissed within four minutes. After that it ends and its queue is dropped, so nothing starts by itself when a timer that nobody dismisses stops after 5 minutes. Media that the user had paused stays paused and can still go on ([media-player.md](media-player.md)) |
| a spoken answer, an announcement or an Assist run | waits for the whole run and for the sound, as above | waits up to 30 s from the time the pass is due, then replaces the speech. Speech without sound gets 2 s ([speech and the alarm](#known-limit-speech-and-the-alarm)) |
| an open voice input | never | never, also after 30 s |

### Known limit: speech and the alarm

Two rules hold for a due alarm:

1. A due alarm waits at most 2 s for speech without sound, counted from the later of the time it is due and the last moment a live command without speech, an open microphone or speech that the output was playing held it back. It then starts within 2.5 s of that moment. Silent messages and the agent's own cue never move that moment. After 30 s from the time due, only an open microphone holds the alarm.
2. New speech cuts a melody that can be heard. The next pass follows rule 1.

In detail:

- The alarm replaces silent speech at the first of: 2 s after that moment, 30 s after the time due, or the first try from the time due on at which this speech has been silent for 5 s without a break. A try is made at the end of the 2 s and at the end of the 5 s. Silence counts from when the speech was accepted or from the end of its last sound.
- From that same moment silent speech cannot begin to sound any more, even before the alarm has taken the output. It is then reported as not played.
- Speech counts as sounding only once the output plays it, which takes about 80 ms of sound. Until then the alarm treats it as silent, so speech whose start crosses the deadline loses. A clip shorter than that is played at its end.
- The first pass is due when the timer ends, or at the unmute if that is later. Speech that began to sound when that pass was already overdue is cut, even if the alarm learned of the end a moment later. It may be heard for that moment and is reported once as not played.
- Each following pass is known to the player ahead of its time, so speech cannot slip in front of it.
- The melody waits for a live command: one that the agent is starting, streaming or waiting for the end of. It can start while a command is being aborted or cleared away, when the microphone source is gone and a late answer is dropped, and while a failed announcement still waits to be reported. The short cues wait for those too.
- The melody has one player worker of its own beside the two that speech, cues and media share, so speech that is still ending cannot keep it out.
- While two workers are still busy and no speech is ahead of the alarm, a new message is refused from the time the pass is due until the melody plays. It would have to wait, and it must not wait in front of the alarm.
- A chime that Home Assistant sends ahead of a message is real speech and holds the alarm while it sounds. The message behind it is silent again once the chime has ended, and gets about 2 s.
- The 30 s belong to each pass, not to the timer. New speech cuts the melody of an alarm that has rung for more than 30 s, and the next pass has its own time due and its own 30 s.
- Muting and unmuting starts a new pass with a new time due. A second timer that ends changes nothing.
- A pass counts only once the output plays it. The hardware output starts after about 80 ms of sound, and everything written before that is dropped unheard when something else takes the output.
- A message that replaces a melody nobody has heard does not move the pass: the same melody is tried again, with the same time due. The same holds for a melody that an open microphone takes away, and the 2 s then start again.
- From the deadline of the pass until the melody plays, a new message is refused and cuts nothing. A melody that starts because of 5 s of silence or because 30 s have passed refuses messages from its acceptance.

Known limits:

- If the first alarm check is late, the 2 s start when the timer ended, or at the last unmute if later. A live command that the check sees still holds the alarm. A command that ended before that first check can lose its answer. For example, the timer ends at 10 s, the command ends at 12.5 s, the answer starts at 12.8 s and the first check at 13 s cuts it. This also applies when timers are enabled by hand in `/etc/opendot/satellite.args`. Before any image enables `--timers`, the change that takes the output only with the first sound must record when each hold actually ended and keep that answer.
- Speech that needs more than about 2 s for its first sound loses to a due alarm: it is not heard, and an announcement or answer is reported as not played.
- After a command the alarm can start up to 2.5 s after the command's last step.
- A message, also a very short one, that is still silent when an overdue alarm starts, or that arrives before that alarm is heard, is not played. Home Assistant gets "not played" for an announcement or an answer.
- A melody that is cut right after its start counts as rung.
- The 2.5 s assume an output that works.
- Speech whose first sound comes after more than 5 s sounds. An alarm that becomes due while it sounds waits for it as for any other speech, up to 30 s from the time due.
- Speech that runs dry, whose sound has started and whose data then stops, still counts as sounding. A full stall holds the alarm a little over 5 s after the sound ran out (the stall limit plus up to one retry of 250 ms), and data that drips in holds it up to 30 s from the time due. Speech whose headers come at once and whose first sound comes after more than 5 s was given up before, and can now hold an alarm when it runs dry. `/etc/opendot/satellite.args` can switch timers on by hand, so this is reachable.
- While speech waits for its first sound, the wake word can also dismiss a timer that has ended and not sounded yet. Then no command starts and the speech goes on waiting.

## Mute

The microphone mute switch is the privacy state of the device, and OpenDot treats it as "no lights, no sounds of its own". While it is on, or its state is unknown, a timer makes no sound and no light, and one that already sounds stops at once. The timers go on counting. A timer that ends meanwhile stays pending and rings after the unmute if its five minutes are not over.

This also means that everything that makes the mute state unknown keeps timers silent as long as it lasts: a fault of the mute input, a microphone that failed or is being reopened, the end of the console of a simulated input, and the time after a start until the switch has been read as off.

## Dismissal

One dismissal silences every timer that rings and leaves the running ones alone.

| Way | Works |
|---|---|
| Action button | with the mute off. The press only silences and starts no Assist run. If a run is active, the first press ends that run |
| wake word | with the mute off and Home Assistant connected, in the pauses of the melody, because the input is closed while the output plays, and while speech has no sound yet ([known limit](#known-limit-speech-and-the-alarm)) |
| console `dismiss` or `stop` | always |
| the button **Dismiss ringing timers and alarms** in Home Assistant | always, also while the microphones are muted, without a sound. It does nothing if nothing rings. This version has no wall-clock alarms, so what it silences are finished timers |
| cancelling the timer in Home Assistant | for this one timer |
| muting the microphones | silences at once; an unmute within the five minutes makes it ring again |
| nobody | **each timer stops by itself after 5 minutes**, with sounds or without |

**Stopping the media player does not dismiss.** `media_player.media_stop` ends music, a spoken answer or an announcement, and the ringing timer keeps ringing. The agent cannot tell whether a person or an automation sent it, and Music Assistant sends it on its own.

**If an automation of yours ends an alarm with `media_player.media_stop`,** change it to press the button (`button.press` on the device's `Dismiss ringing timers and alarms`).

A tap on the top does not dismiss a timer yet ([below](#not-connected-yet)).

Two console commands are new. `timers` prints the counts and the light, for example `timers: 2 running, 0 paused, 1 ringing, ringing light`. `dismiss` silences, or answers `voice: refused, no timer rings`. Names never appear in the log, because they are what someone said.

## Ring

| Scene | Look |
|---|---|
| countdown | violet, RGB (160, 0, 255), for the running timer that ends first. All twelve modules at the start of a timer of up to 15 minutes, or when a longer one has 15 minutes left, then one less with each twelfth of that time and at least one until the end. Before the last 15 minutes the ring stays dark |
| ringing | the same violet breathing over eight steps of 200 ms, never fully dark |

If the order of the modules around the ring is not known, which holds for both chips today, the countdown lights all modules evenly and dims with the time left. Only a measured order removes one module at a time.

The priority is mute (dark), listening and thinking, error, speaking, ringing, countdown, idle. A change of the volume covers them for a moment as before. A scene is a function of the time alone, so a frame that comes late is skipped and nothing waits for a transfer. The scheduler does not know the ring; the ring worker asks for the light when it draws.

On an Echo with the LP5036 the timer scenes use the ring of the satellite (`satellite-ring`) under the same [approved ceiling of 26 of 255](peripherals.md#measurements-still-needed) as every other scene. Violet lights two channels per module, 24 in all, which is the brightest scene that the calculation behind the ceiling covers. The ceiling is calculated, not measured. For the IS31FL3246 `approved()` in `agent/src/hardware_ring.rs` returns `None`, so that ring stays dark. No timer scene has been shown on a real Echo.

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
| `timers` | 144 checks passed. Both timers that ended without Home Assistant rang 0.01 s late, the second after the agent had been killed and away for 8 s |
| `timers-unattended` | 36 checks passed. The timer stopped by itself after five minutes, and no sample was above -3 dBFS |
| `announcements`, `simulated-lp5036`, `synthetic` | passed (277, 212 and 175 checks) |
| `cargo test --locked -p opendot-agent --all-features` | 592 passed, 7 ignored |

With the wake word model and a speech sample, one of the ignored tests, `the_wake_word_starts_a_run_in_the_simulated_satellite`, timed out on that machine. It does so on `b2609b8` too. The timing limits of the Core check need a machine that is not short of memory: two earlier runs timed out while the machine was swapping, with Home Assistant itself standing still.

## Not connected yet

Each of these needs its own review.

1. **The service.** The launcher does not pass `--timers` by itself. It may pass `--timers /data/opendot/timers.json` only when `$RUN/data-state` is `persistent`, otherwise `--timers memory`, and the agent must be able to write in that 0700 directory. `opendot-data-save` does not fit, because it accepts a fixed list of names.
2. **Top tap.** The [accelerometer](accelerometer.md) detects taps. A new `Dismissal` for it is treated like the Action button (`needs_notice`), and a tap that silences does nothing else.
3. **The speaker.** With `--output speaker` the sounds pass through its `Sink` and ceiling. `--playback-disabled` builds no player, and without the device tree property `opendot,playback-enabled` the kernel refuses every speaker PCM, so each of them forbids the sounds by itself. No timer sound has been played on an Echo.
