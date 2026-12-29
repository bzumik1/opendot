# Timers, alarms, their sounds and the ring countdown

The voice satellite keeps the timers that Home Assistant's Assist starts on it ("set a five minute timer for pizza"). It counts them down by itself, rings when one ends, shows the last minutes on the LED ring and can keep them over a restart.

**Off by default.** Without `--timers` the agent does not advertise the feature and ignores the messages, so Assist answers that the device has no timers. [Alarms](#alarms) are a second option on top of it, off by default as well. Everything here was tested with simulated outputs, rings and inputs and an isolated Home Assistant. No Echo was contacted and nothing was played on a speaker.

```sh
opendot-agent serve --encryption-key-file KEY --voice ul9 --timers memory
opendot-agent serve --encryption-key-file KEY --voice ul9 --timers /data/opendot/timers.json
```

**What a sound needs today.** These commands alone ring nothing: the speaker output starts at volume 0, there is no sound while the microphones are muted or their state is unknown, a player has to be configured (`--announce-source` in a build with `announce`), and the evidence that the mute switch of the hardware is read correctly is absent, so on an Echo the production path refuses to open the microphone `[S]`.

| Option | Meaning |
|---|---|
| `--timers memory` | keeps timers in memory; they are gone after a restart |
| `--timers FILE` | also saves them in this file ([State file](#state-file)); an unusable path is logged and the timers work in memory. A value without a file name, such as `/`, is an error and the agent does not start |
| `--playback-disabled` | takes no value and wins over `--announce-source`: no player is built, so there is no sound of any kind, and timers still count, light the ring and can be dismissed |

`--timers` needs `--voice`. Sounds need a build with an output (`announce`) and `--announce-source`. Without them the agent logs `without sounds` and a finished timer shows on the ring only. The service of the image, which runs `serve` with the `satellite` feature, does not pass `--timers`, and `serve-ul9` has no timers. The [service](#service) adds them only when its argument file asks for them.

Home Assistant 2026.12.2 has no message for a wall-clock alarm ("wake me at seven") on a satellite, and Assist cannot set one here. [Alarms](#alarms) are set by automations. Where a rule below says that a timer rings, it holds for a ringing alarm too.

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

At most 32 timers count and 32 ring. The last 64 ended identifiers are remembered while the agent runs, which is how a late *finished* is recognised. They are not in the state file: if the agent restarts between the dismissal of a timer and a late *finished* for it, the timer rings once more. Home Assistant sends *finished* only at the end of its own countdown, so this needs a restart within the few seconds in which both ends differ, or a timer that was paused or extended in Home Assistant while the device was away. An alarm has no such gap, its served times are saved.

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
| the word "stop" | with [`--local-stop`](local-stop.md) and the mute off, also over the melody and without Home Assistant |
| the button **Dismiss ringing timers and alarms** in Home Assistant | always, also while the microphones are muted, without a sound. It does nothing if nothing rings |
| cancelling the timer in Home Assistant | for this one timer |
| muting the microphones | silences at once; an unmute within the five minutes makes it ring again |
| nobody | **each timer stops by itself after 5 minutes**, with sounds or without |

**Stopping the media player does not dismiss.** `media_player.media_stop` ends music, a spoken answer or an announcement, and the ringing timer keeps ringing. The agent cannot tell whether a person or an automation sent it, and Music Assistant sends it on its own.

**If an automation of yours ends an alarm with `media_player.media_stop`,** change it to press the button (`button.press` on the device's `Dismiss ringing timers and alarms`).

A tap on the top does not dismiss a timer yet ([below](#top-tap)).

Two console commands are new. `timers` prints the counts and the light, for example `timers: 2 running, 0 paused, 1 ringing, ringing light`, followed by `; alarms: 1 armed, 0 ringing` with `--alarms`. `dismiss` silences, or answers `voice: refused, no timer rings`. Names never appear in the log, because they are what someone said.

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

### Alarm checks

```sh
HA_PULL=never sh tools/ha-core-check.sh STATIC_X86_64_AGENT alarms
```

The unit and property tests hold the sync rules against a simple model with random calls, restarts, clock offsets and dismissals, feed the state file truncated and altered input, and cover calls from old connections, failed writes and every way of dismissal. `tools/ha-core-alarms-check.py` runs a stock Home Assistant Core and the static agent in one container with `--network none`: the three actions, the refusals with their texts, the blueprint, also without a switch, with a removed entity, two long names with the same start and an unavailable switch, an entity that is unavailable for just under and just over ten minutes, an alarm that rings with the connection cut and after the agent was killed, a restart without a clock and a restart of both sides. The unchanged `timers` check runs beside it. The service tests cover each data state, a link and a wrong mode for `auto`.

`tools/ha-core-local-stop-check.py` rings a timer in the same kind of container, with a simulated microphone, and plays recordings of "stop" into it: connected, with the connection cut, after a restart of the agent, against the mute, speech without the word, music, and without `--local-stop`. It needs the model and the recordings, and neither is in the repository:

```sh
OPENDOT_STOP_MODEL=stop.tflite OPENDOT_STOP_RECORDINGS=DIRECTORY HA_PULL=never sh tools/ha-core-check.sh STATIC_X86_64_AGENT local-stop
```

`DIRECTORY` holds `clean/*.stop.pcm` and `libri/*.pcm`, 16 kHz mono S16LE. The static agent for all these checks is built with `--features simulated-voice-input,simulated-output,simulated-peripherals,announce`.

Results of 29 December 2026 on an x86-64 machine `[M]`, everything simulated, no Echo and no audible sound:

| Check | Result |
|---|---|
| `alarms` | 142 checks passed |
| `local-stop` | 95 checks passed. Three of the spoken words needed another attempt. The recordings were synthetic speech, picked from those the model finds at a score of 250 or more, so this shows the path and not how often the word is heard |
| `timers` | 144 checks passed |
| `timers-unattended`, `synthetic`, `announcements`, `simulated-lp5036` | passed (36, 175, 305 and 212 checks) with the agent before the fixes of the review; not run again since |
| `cargo test --locked -p opendot-agent --all-features` | 842 passed, 8 ignored |
| the ignored test with the real model, one recording of the word over the melody | passed |

## Service

`/etc/opendot/satellite.args` already carries extra options, one argument per line, from `userdata/opendot/satellite.args`. Three values are resolved by `opendot-agent-supervise` at each start of the agent. The word `auto` stands alone on the line after its option:

| Lines | Becomes |
|---|---|
| `--timers`, `auto` | `--timers /data/opendot/timers.json` if `/run/opendot/data-state` is a plain file that says exactly `persistent`, with or without a final newline, and `/data/opendot` is a directory, not a link, owned by the agent's user with mode 0700; otherwise `--timers memory`, with the reason in the log |
| `--alarms`, `auto` | the same with `alarms.json` |
| `--local-stop`, `auto` | `--local-stop` with the model of the image if it is readable; otherwise both lines are left out, with the reason in the log |

Nothing is enabled by the image: without these lines the agent starts as before. The supervisor creates no directory and changes no mode. The resolved options are extras like every line of the file: after three quick failures the agent starts without them. A crash later than five seconds after the start is not a quick one and does not count. `persistent` is written only after the read-write mount and the owner, mode and link checks of `opendot-data-save --prepare`.

The model is part of an image only with `OPENDOT_LOCAL_STOP=1` (default 0, needs `OPENDOT_SATELLITE=1`). The eighth argument of `tools/check-observer-image.sh` is that switch, 0 without it. With 0 the check refuses an image that has the model or its provenance file; with 1 it compares the digest of the model and the whole provenance file with what `tools/wake-word-models.sh` pins.

## Top tap

**The call below is built and tested; the accelerometer does not call it yet.**

`Voice::dismiss_tap(impact: Instant) -> bool` silences with `Dismissal::TopTap` what began to ring before the impact, if the impact is at most 1 s old and not in the future. Something that begins to ring after the impact goes on. It needs the mute off, which is read again at the moment of the change ([ordering](local-stop.md#what-a-hit-does)); the comparison and the change happen under the lock of the timers (`Timers::dismiss_before`, which [Local "Stop"](local-stop.md#what-a-hit-does) uses too). It does nothing else. `true` means that the tap is used up. The accelerometer thread is to call it first and to go on to answers and media only after `false`.

## Alarms

```sh
opendot-agent serve --encryption-key-file KEY --voice ul9 --timers memory --alarms /data/opendot/alarms.json
```

**An alarm that Home Assistant got a success for can therefore still be silent.** Success is about the deadline and the file, not about the sound: the speaker output starts at volume 0, there is no sound while the mute is on or unknown, a player has to be configured, and without evidence for the mute switch of the hardware the production path on an Echo refuses to open the microphone `[S]` ([release gates](#release-gates)).

One Home Assistant with alarms per speaker is supported. Two would refuse and close each other's connection with their calls.

`--alarms memory` keeps alarms in memory, `--alarms FILE` also saves them in this [file](#alarm-state-file). It is off by default and needs `--timers`. Neither file may be the other one or the `.NAME.new` that the other one is written through, also not by way of a linked directory; the agent then refuses to start. Home Assistant 2026.12.2 has no alarm for a satellite. Two ways were compared:

| Way | For | Against |
|---|---|---|
| An automation calls `timer_list.create_timer` before the alarm | nothing to build | the list is in the memory of Home Assistant: after its restart the timer on the device can no longer be changed or cancelled. A call made while the device is away is lost without an error. The ring counts down in the bedroom |
| ESPHome device actions (messages 41, 42 and 131) | can be repeated without effect, acknowledged, named; the timer protocol stays as it is | a few messages more in the agent |

The second is chosen. With `--alarms` the device offers three actions with response status:

| Action | Arguments |
|---|---|
| `alarm_set` | `alarm_id` string of 1–64 bytes, `due` and `now` integers, `name` string |
| `alarm_clear` | `alarm_id`, `now` |
| `alarm_time` | `now` |

`due` is the time of the next occurrence and `now` the time of the call, both in Unix seconds from Home Assistant. Home Assistant knows the time zone, summer time and the calendar; the device rings `due − now` seconds after the call by its monotonic clock, alone. Because every call carries the time, the device needs no clock and no time server. The result comes back with message 131, so a refused or lost call is an error in the automation. The action is `esphome.NAME_alarm_set` and so on, with the ESPHome name of the device and hyphens as underscores. The integers of the protocol end in January 2038.

An **occurrence** is the pair of `alarm_id` and `due`. For each `alarm_id` the device keeps at most one armed occurrence, and the exact `due` of the last eight that rang or were dropped as too old: the *served* ones, also over a restart. So an alarm does not ring twice when the clock of Home Assistant is set back a little, and a new time between two served ones still rings.

A call is handled in this order:

1. Refused with a text and without effect: `wrong arguments` (also an integer outside 32 bits, and a number sent twice with different values), `alarm_id is not valid`, `due is not within the next seven days` (not 1 to 604800 s after `now`), `now is not a time this device accepts` (before 2026), `too many alarms` (more than 32 armed), `too many calls wait for the disk` (64 answers already wait; a call that asks for no answer is not counted or refused).
2. Every armed occurrence of every `alarm_id` is set by `now`: it is due in `due − now`. One with `due ≤ now` has come although the device has not rung it yet. It rings now if it is less than ten minutes late, otherwise it is dropped and logged. In both cases it is served. `alarm_time` ends here.
3. `alarm_set`: an occurrence that is ringing or served changes nothing. Otherwise it is armed, in place of the armed one.
4. `alarm_clear`: the armed occurrence is removed. A ringing one goes on.

What follows from the rules:

| Case | Result |
|---|---|
| sync at 07:00:00 for tomorrow while today's has not rung | today's rings by rule 2, tomorrow's is armed |
| at 06:59:55 moved from 07:00 to 08:00 | rings at 08:00 only |
| a new alarm for 30 s after a dismissal | rings; it is another occurrence |
| the same sync again after a dismissal, also after a restart | nothing, it is served |
| the phone's sensor forgets the alarm when it begins to ring | a clear does not silence what rings |
| the same alarm cleared and set again | armed again |

The 32 counts armed alarms. An `alarm_id` without one is remembered for its served times, 48 identifiers at most; a 49th replaces the oldest of those with nothing armed, whose served times are then forgotten. At most 32 alarms ring at once; a 33rd takes the place of the oldest in the list, which is logged, and the melody goes on. An alarm that comes through rule 2 or after a restart, less than ten minutes late, rings for the full ten minutes. A `name` is cleaned and cut as a timer's. It is never logged.

Calls of one connection arrive in order. A call from a connection that is older than the one of the last accepted call is refused under the lock of the alarms, and the agent closes that connection. So a delayed call of a lost connection cannot undo a newer one, and a second client that is still alive reconnects and is accepted again.

**What the answer means.** With a file, success is sent only after the change is on the disk; a call that changes nothing is answered at once only if the state it asks for is already on the disk, otherwise it starts the write again and waits for it. If saving fails the alarm works in memory and the answer is the error `armed, not saved` or `cleared, not saved`. Success means that the state after this call, and after every later call that replaced it before the write, is on the disk: an `alarm_set` followed by an `alarm_clear` before the writer got to it is answered with success, and the file has the cleared state. The answer comes later from the writer's thread, and the connection does not wait for it. If the connection ends before the answer is sent, it is lost: the caller sees an error or a timeout and repeats the call. With `memory` success means in memory. If the answer does not come, the caller must repeat the call.

At the end the agent waits at most one second for each of the two files. If the last state of either is not on the disk, it exits with status 1.

To silence from Home Assistant press the button `Dismiss ringing timers and alarms`, as for a timer ([dismissal](#dismissal)).

### Blueprint

[`opendot_next_alarm.yaml`](../home-assistant/blueprints/automation/opendot_next_alarm.yaml) keeps one alarm on the speaker at the next time of an entity. To use it:

1. Copy the file to `blueprints/automation/opendot/` in the configuration of Home Assistant, or import it in *Settings → Automations & scenes → Blueprints*.
2. Make an automation from it and choose the time (`input_datetime`, or a timestamp sensor such as the next alarm of the companion app), the ESPHome name of the speaker (`opendot_kitchen` for `esphome.opendot_kitchen_alarm_set`), any entity of the speaker, and if wanted a switch and a name.

An `input_datetime` with only a time repeats every day. Over a change of the clocks, a time that does not exist that night rings an hour later (02:30 at 03:30), and a time that exists twice rings the first time only; set between the two, it rings the next day. This was checked with the same arithmetic on Python's `zoneinfo` for Europe/Prague, not by running Home Assistant over a change.

The alarm is identified by the entity ID of the automation, or by its MD5 if that is longer than 64 bytes, so renaming the automation leaves the old alarm on the device until it has rung. Deleting or disabling the automation does not clear it either; switch it off first.

It sends the next occurrence when the entity changes, when Home Assistant starts, when the device returns, and every ten minutes. Runs are queued, and the times are computed when the run starts. Home Assistant drops a run when ten already run or wait; the next run, at the latest the one every ten minutes, repairs that. A run with a next occurrence sends only `alarm_set`, and one that clears only `alarm_clear`, because both set all alarms by the time as well and a call before them could let the old time ring. If the entity has no time yet, it sends `alarm_time` at once, so an alarm that came due during a power cut rings as soon as the device is back. It clears when the switch is off, when the entity has a time that is past or more than seven days ahead, when the entity does not exist, and when it has been `unknown` or `unavailable` for ten minutes, because sensors are so for a moment after a restart. A switch that is `unknown`, `unavailable` or gone counts as on, only `off` clears: an alarm too many is better than a missed one. An entity that is not there yet while Home Assistant starts or reloads clears the alarm too, and its return sets it again. A past time clears nothing that rings. While the speaker is away a run fails and Home Assistant logs the error; the alarm is sent again when the speaker returns.

Alarms and timers have separate identifiers and share the melody, the limits of the sounds and all ways of dismissal. An alarm makes no cue when it is set and has no countdown on the ring; only the ringing shows. It rings for up to 10 minutes.

### Alarm state file

Alarms have a file of their own, so the format and the content of the timer file do not change, and an older agent in the other slot neither reads nor overwrites them. It follows the rules of the [state file](#state-file): strict reader, atomic writer, mode 0600, boot identifier, monotonic and wall stamp. Per alarm it has `id`, `name`, `due`, `left_ms` (both `null` when nothing is armed) and `served`, the last eight served times; per ringing one `id`, `name`, `due` and the time to its limit. The reader takes at most 64 KiB, a time left of at most seven days for what rings, and for what is armed any time left that two times of a call can name: a sync that sets the clock back can leave more than seven days, and the reader takes whatever the writer writes. A sync that moves a deadline by two seconds or less is not written. A dismissal is written at once; a power cut before that makes the alarm ring again.

| Situation | Alarm rings |
|---|---|
| Home Assistant or Wi-Fi away at the time | on time |
| Agent restarted | on time, from the state file |
| Power cut, Home Assistant reachable afterwards | on time after the first sync, or at that sync if it is less than ten minutes late |
| Power cut, Home Assistant away | late by the time off plus up to a minute. Without a battery clock nothing can avoid that |
| Changed in Home Assistant while the device is away | corrected on return; if it does not return before the old time, the old time rings |

A **timer** after a power cut needs no correction of its own: Home Assistant keeps it and sends *finished* at the right time if the device is connected again.

### Release gates

Alarms must not be called reliable before these are settled. The first three are for Jakub to decide:

1. **Volume.** The speaker output starts at volume 0, so after a restart a timer or an alarm is silent until someone sets a volume, and with Home Assistant away nobody can except at the buttons. An audible alarm needs an approved stored volume, or a minimum volume for alarms, on this speaker.
2. **Mute.** Timers and alarms give neither sound nor light while the microphones are muted ([above](#mute)). Ordinary music is not affected by the mute switch ([media-player.md](media-player.md)). A stock Echo rings `[A]`. Someone who mutes at night is not woken.
3. **Snooze.** Stock has nine minutes `[A]`. Here every dismissal ends the alarm.
4. **Setting an alarm by voice** needs an intent in Home Assistant.

## Not connected yet

**The top tap**, see [above](#top-tap).

**The speaker.** With `--output speaker` the sounds pass through its `Sink` and ceiling. `--playback-disabled` builds no player, and without the device tree property `opendot,playback-enabled` the kernel refuses every speaker PCM, so each of them forbids the sounds by itself. No timer or alarm sound has been played on an Echo.
