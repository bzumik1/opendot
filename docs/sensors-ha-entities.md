# Room temperature, accelerometer and tap in Home Assistant

`opendot-agent serve --sensors /sys` sends five more entities next to [CPU temperature and the light channels](home-assistant.md#sensors): an estimate of the room temperature, whether it can be trusted, whether the accelerometer works, whether the Echo is being moved, and taps on it.

**Nothing on this page has run on an Echo.** The code was tested with synthetic files, and with a real Home Assistant Core in a container. The kernel and device tree patches for the thermistors and the accelerometer are separate work with their own bench checks. Without them the entities exist and say "unknown" or "off". The service on the Echo (`S60opendot-agent`) does not pass `--sensors`, so an installed image has none of these entities until somebody decides that it should.

## Entities

| Name | Platform, object id | Properties | Value |
|---|---|---|---|
| Room temperature | `sensor`, `room_temperature` | °C, device class `temperature`, one decimal, state class `measurement` | the estimate, only while it is trustworthy; otherwise unknown |
| Room temperature trustworthy | `binary_sensor`, `room_temperature_trustworthy` | diagnostic, `mdi:thermometer-check` | on while there is an estimate; otherwise unknown, never off |
| Accelerometer available | `binary_sensor`, `accelerometer_available` | diagnostic, `mdi:axis-arrow` | on while samples arrive, off when there is no sensor or it fails |
| Movement | `binary_sensor`, `movement` | device class `moving` | on while the Echo is moved, tilted or shaken and for 5 s after; unknown without an accelerometer |
| Tap | `event`, `tap` | types `single` and `double`, `mdi:gesture-tap` | the last tap |

Home Assistant builds the entity ids from the device name, for example `event.opendot_a1b2c3_tap`. The keys are `fnv1(object id)`, as for every other entity, so they survive a restart of the agent.

All five are always listed with `--sensors`, with or without the hardware. The list does not depend on when a driver appears, so nothing vanishes from the registry after a bad boot. "Unavailable" still means that the connection is gone.

A state is sent after `SubscribeStatesRequest` and then when it changes. A tap goes once to every client that was subscribed when it happened. A client that connects later does not get old taps, and one that could not be sent within 2 s is dropped, because a late tap is worse than none.

## Options

| Option | Default | Meaning |
|---|---|---|
| `--sensors SYSFS` | off | turns on all sensors, `/sys` on an Echo |
| `--room-temperature FILE` | none | calibration of this unit; without it the room temperature stays unknown and the thermistors are never read |
| `--proc PROCFS` | `/proc` | where the uptime and the playback state come from (tests) |

`--room-temperature` needs `--sensors`, `--proc` needs `--sensors` or `--diagnostics`.

**`--sensors` is no longer read-only.** When the agent finds the accelerometer it writes `100` to its `sampling_frequency`, unless that is already the value. The driver starts the sensor at 1 Hz, which is useless for taps. The value is lost at a reboot. Nothing else is written.

## Room temperature

The estimator is in [`peripherals/src/room`](../peripherals/src/room.rs). It takes a weighted sum of the board thermistors and subtracts an offset for the heat of the Echo itself:

```
room = Σ weight · thermistor − offset
```

The default is thermistor 0 alone. It sits closest to the room, but the offset differs between units and depends on the software and the place, so it has to be measured on each unit. A file that sets no `offset` counts as uncalibrated, and so does a missing or malformed file: the agent logs why, once at start, and carries on.

### Calibration file

One `key = value` per line, no comments. An unknown or repeated key or a value out of range refuses the file.

| Key | Default | Range | Meaning |
|---|---|---|---|
| `offset` | none | −10 to 30 | °C to subtract; setting it marks the unit as calibrated |
| `warm_up` | 6000 | 0 to 86400 | seconds of uptime before the estimate counts |
| `load_settle` | 6000 | 0 to 86400 | seconds of known quiet before the estimate counts |
| `smoothing` | 0 | 0 to 86400 | time constant of a filter on the result, seconds |
| `ntc0.weight`, also `ntc1`, `ntc3`, `ntc4` | `ntc0` = 1 | −2 to 2, not 0 | must add up to 1 |
| `ntc0.time_constant` and so on | 0 | 0 to 86400 | filter on one thermistor, seconds |

The file is read once, at the start of the agent. It belongs to one unit and never goes into the image or the repository.

**Do not set an offset before the bench check of the shared ADC has passed.** The thermistors and the SoC temperature sensor use the same converter. A disturbed conversion could, in the worst case, look like an overheated SoC, and the kernel would power the Echo off. This has not been seen, but it has not been ruled out on this kernel either. The offset is what makes the agent read the thermistors, once a minute and only those with a weight.

### When it is trustworthy

All of these have to hold:

- the file sets an offset;
- the uptime is at least `warm_up`;
- the last `load_settle` seconds were quiet, and the agent knows it;
- every thermistor in the sum was read, and the last estimate is less than 150 s old.

Load means playback or a bright ring, because both heat the Echo for a long time afterwards. The agent looks every 10 s:

| Load | From | Rule |
|---|---|---|
| Playback | `/proc/asound/card*/pcm*p/sub*/status` | any playback stream is `RUNNING` or `DRAINING` |
| Ring | brightness and colours of the twelve LED modules in sysfs | at least 10 % of full white in two looks in a row |

With `--diagnostics`, throttling and heat soak count as load too, see [the diagnostics](power-thermal-diagnostics.md#effect-on-the-room-temperature).

If any of them cannot be read, the load is unknown, and unknown counts as load. The estimate then has to wait for a full `load_settle` again. The same goes for a start of the agent, since it cannot know what happened before: **with the defaults the first value comes about 100 minutes after every start of the agent.** A short sound costs the same 100 minutes if one of the looks falls into it, and goes unseen if not.

Limits of this:

- `/proc/asound` needs a kernel with `CONFIG_SND_VERBOSE_PROCFS`. Without it the load stays unknown, and so does the room temperature.
- The 10 % are a guess; nobody has measured how much heat the ring makes.
- On boards with the IS31FL3246, the brightness of the frame LED is not counted.
- The load is looked at every 10 s, but the estimate is made once a minute. After playback starts, the last value from before it can stay for up to a minute.
- With a `time_constant` or `smoothing`, a single failed read of a thermistor starts the filter again, but not the wait. The next value is trusted although it is not smoothed yet. The defaults use neither.
- A busy CPU or radio heats the Echo too and is not seen.
- "Trustworthy" is never off. While the estimate settles, both entities are unknown, and only the log of the agent says whether it is warming up, waiting for quiet or not calibrated.
- About ±0.5 °C can be expected from a calibrated, idle unit. That number comes from one public log of another unit, not from a measurement with OpenDot. The estimate follows a change of the room with a delay of about 20 minutes.

## Accelerometer

[`peripherals/src/accel.rs`](../peripherals/src/accel.rs) finds one IIO device named `lis2dh12_accel` or `lis2dw12`, checks its scale, rate and mount matrix, and gives m/s² in the axes of the Echo. The kernel has to provide it; the agent never touches I²C itself. If the sensor is absent, not bound to its driver, there twice, or answers with something it cannot give, the agent logs the reason once and looks again every 10 s. It logs that the sensor works, with the real sample interval, after 100 good samples in a row. If a sample takes longer than 5 s, "Accelerometer available" turns off until the read returns.

The agent reads one sample after another and waits so that there are at most 50 per second.

### Taps

The detector in [`peripherals/src/tap.rs`](../peripherals/src/tap.rs) is a state machine without a clock of its own: the same samples and times always give the same result. It compares each sample with a slowly following baseline, on the axis where the difference is largest, so it does not matter how the Echo stands.

| Setting | Default | Meaning |
|---|---|---|
| `threshold` | 2.5 m/s² | a pulse starts above this difference from the baseline |
| `jerk` | 1.5 m/s² | and only if the last step between two samples was larger than this |
| `release` | 1.0 m/s² | the pulse ends below this |
| `max_pulse` | 150 ms | a pulse still there after this time is movement |
| `refractory` | 100 ms | ringing after a pulse is ignored |
| `double_window` | 500 ms | a second pulse within this time from the first makes a double tap |
| `quiet_step`, `quiet` | 0.4 m/s², 500 ms | after movement, steps must stay this small for this long before taps count again |
| `max_gap` | 200 ms | a longer gap between samples starts over |
| `baseline` | 1 s | time constant of the baseline |
| `movement_hold` | 5 s | how long Movement stays on |

A tilt or a push leaves the acceleration changed for longer than `max_pulse`, and a vibration keeps producing pulses. Both are movement, not taps, as long as the samples are close enough together to see it; the limits are below. A third pulse within the window makes the whole group movement, so a triple tap gives no event. A single tap is reported only when the window for a second one is over, 500 ms after it. The settings are a `Config` in the library; the agent uses the defaults and has no option for them.

### What not to expect

- **Many short taps will probably be missed.** The driver measures one axis at a time and waits for each, about 60 to 90 ms for a full sample by its source code. A tap lasts a few milliseconds to a few tens. The table below shows what that does.
- **Double taps are worse off than single ones**, since both pulses have to be seen. Use either event where it does not matter which.
- The thresholds come from reasoning and synthetic signals. How hard one has to tap a real Echo is not known.
- Pressing a button, putting something down next to the Echo, or a bass note from its own speaker can look like a tap. Taps are not suppressed during playback.
- Vibration at a multiple of the sampling rate can look like no movement at all.
- After movement, steps of 0.4 m/s² or more, for example from loud bass, keep "Movement" on beyond its 5 s, and no tap counts until it is quiet for 500 ms.
- Two taps less than about 150 ms apart can count as movement, even with fast samples.
- The polling keeps the I²C bus busy all the time.

The detector with rectangular pulses of 8 m/s², in 40 positions relative to the samples. This is a calculation, not a measurement on an Echo:

| Signal | 10 ms | 60 ms | 70 ms | 80 ms | 90 ms |
|---|---|---|---|---|---|
| one tap of 30 ms gives `single` | 40 | 20 | 17 | 15 | 14 |
| one tap of 100 ms gives `single` | 40 | 40 | 40 | 40 | 40 |
| two taps of 30 ms, 200 ms apart, give `double` | 40 | 7 | 12 | 0 | 0 |
| the same two taps give `single` | 0 | 26 | 10 | 30 | 23 |
| two taps of 100 ms, 300 ms apart, give `double` | 40 | 40 | 40 | 40 | 40 |
| a push of 200 ms gives `single` instead of movement | 0 | 27 | 40 | 20 | 31 |
| a push of 250 ms gives `single` instead of movement | 0 | 0 | 17 | 0 | 9 |
| a push of 300 ms gives `single` instead of movement | 0 | 0 | 0 | 0 | 0 |

A short shake can also pass for a tap at these intervals. In a sweep of sine bursts from 1 to 100 Hz, 0.3 s long and 8 m/s² strong, 15 % gave `single` at 80 ms and 23 % at 90 ms. Shakes of a second or more did so in less than 1 %.

So this suits a convenience such as snoozing an alarm that also has another way to be stopped. Do not hang anything on it that matters, such as a lock or an alarm system. The way to reliable taps is the FIFO or the interrupt of the sensor; the interrupt needs its pin on the board to be found first.

### Example

```yaml
automation:
  - alias: Snooze on a tap
    triggers:
      - trigger: state
        entity_id: event.opendot_a1b2c3_tap
        not_from: unavailable
        not_to: unavailable
    actions:
      - action: script.snooze_alarm
```

`not_from` matters: when the Echo reconnects, the event entity goes from "unavailable" back to its old event, which is not a new tap. The example takes `single` and `double` alike, because a double tap often arrives as `single`. To tell them apart, add a condition on the attribute `event_type`.

## How it is built

| Part | Where |
|---|---|
| Estimator, calibration, thermistors | `peripherals/src/room.rs`, `peripherals/src/room/` |
| Playback and ring load | `peripherals/src/load.rs` |
| Accelerometer | `peripherals/src/accel.rs` |
| Taps and movement | `peripherals/src/tap.rs` |
| Threads, entities, messages | `agent/src/ambient.rs` |

Room temperature and accelerometer each have a thread of their own. A read that hangs stops neither the connection nor the other sensors; the affected values become unknown when they are too old. The room thread does not run without a calibration.

`opendot-peripherals` is `MIT OR Apache-2.0`. The estimator and the accelerometer reader were written for OpenDot as the tools `opendot-room-temp` and `opendot-accel`. Amazon's surface temperature formula, which the first tool can print, is not part of the library. The tools keep their own code, so there are two copies; `tests/parity.rs` in each tool runs both over the same calibration files, temperatures and simulated sensors and fails when a result differs.

## Tests

```sh
cargo test --locked -p opendot-peripherals
cargo test --locked -p opendot-agent
RUSTFLAGS="-C target-feature=+crt-static" cargo build --locked --target x86_64-unknown-linux-gnu
tools/ha-sensors-check.py AGENT
tools/ha-core-ambient-check.sh AGENT
tools/ha-core-sensors-check.sh AGENT
```

`tests/tap.rs` drives the detector with synthetic shocks, noise, tilts, pushes and vibration at sample intervals from 10 to 90 ms. `tests/room.rs` and `tests/load.rs` cover the hold-off after load, unknown load, gaps and missing sensors.

`tools/ha-core-ambient-check.sh` starts the agent and Home Assistant Core 2026.12.2 in one container, isolated as in [home-assistant.md](home-assistant.md#with-a-real-home-assistant-core), on a made-up sysfs. It checks the registry, the unknown states without hardware, a calibrated room temperature after 60 s of quiet, its loss during playback, a sensor that appears and disappears, one event for a tap and one for a double tap, movement after a tilt, and that a restart of the agent repeats no event.
