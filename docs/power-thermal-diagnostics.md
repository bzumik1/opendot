# Power, thermal and noise diagnostics

Three read-only tools for `cannoli` (MediaTek MT8519):

- `opendot-peripherals telemetry` prints the temperature, CPU frequency, load, memory and Wi-Fi signal once, as JSON;
- `opendot-agent serve --diagnostics /sys` sends six of these values to Home Assistant;
- [`tools/acoustic-emi-diag`](../tools/acoustic-emi-diag) looks for noise, hum and interference in a recorded capture, on a PC.

**None of this has run on an Echo.** The [tests](#tests) use synthetic files and signals and a Home Assistant Core in a container. The service on the Echo (`S60opendot-agent`) passes neither `--diagnostics` nor `--acoustic-report`, so an installed image behaves as before.

Labels on this page:

- **[P]** read on an Echo.
- **[S]** stated by the device tree, a kernel patch or the kernel source in this repository's build. The code says so; nobody has checked it on the board.
- **[U]** unknown or not measured. Do not rely on it.

## Power and heat in the MT8519

| Part | What is known | |
|---|---|---|
| CPU | four Cortex-A55 cores in one performance domain, so they always share one frequency | [S] `mt8519.dtsi` |
| CPU frequency | set by the `mtk-cpufreq-hw` hardware from a table in the chip; Linux asks for a step and never sets the voltage itself | [S] |
| Frequencies and voltages in that table | not recorded | [U] |
| CPU idle states | none in the device tree beyond the plain wait for interrupt | [S] |
| CPU supply `VPROC` | MT6395 PMIC on I²C at `0x62`, allowed range 0.6 to 1.39375 V | [S] `mt8519-amazon-common.dtsi` |
| Other MT6395 outputs | 1.1 V (`AVDD2`), 1.8 V (`VIO18`), 3.3 V (`VIO33`), 1.2 V (`LDO1`) | [S] |
| Temperature sensors | six in the SoC, read by `thermal@1100b000` through channel 11 of the AUXADC and calibrated from eFuses; the zone `cpu-thermal` reports the hottest | [S] |
| Kernel's own reading | every 1 s, every 250 ms while it throttles | [S] |
| Throttling | from 85 °C, by lowering the highest allowed CPU frequency; 2 °C hysteresis | [S] |
| Emergency power-off | at 105 °C, forced after 2 s if the orderly way hangs | [S] |
| Wi-Fi | MT7663 on SDIO, a separate source of heat and of supply current bursts | [S] |
| Speaker amplifier | MAX98396; 1.8 V for logic from `VIO18`; the voltage of its power stage is not known | [S], [U] |
| Input power, current of any rail, power of the whole Echo | nothing on the board that Linux can read | [U] |
| Case temperature, heat path, how long the Echo takes to cool | not measured | [U] |

Two consequences:

- **No tool here reports watts.** The SoC temperature and the frequency are the only signs of power use. A number in watts would be invented.
- **The AUXADC is shared** by the SoC sensors and the board thermistors. Reading a thermistor while the thermal controller converts could disturb a conversion, and a false value above 105 °C would power the Echo off. This was found by reading the code. `--diagnostics` and `telemetry` never read a thermistor. They read only `opendot_temperatures` ([patch 0016](../buildroot/patches/linux/0016-thermal-mt8519-report-all-sensors.patch)) and, where that file is missing, `temp` of the zone `cpu-thermal`. The thermal controller converts on its own all the time, and both files only return its last results, so reading them starts no conversion [S]. See [sensors-ha-entities.md](sensors-ha-entities.md#options) for the thermistors.

## What may be read and what must not be written

### Safe to read

| Value | File |
|---|---|
| SoC temperature, passive trip | `opendot_temperatures` or `temp`, `trip_point_*_type`, `trip_point_*_temp` of the thermal zone with the type `cpu-thermal` |
| Throttling | `cur_state` of the cooling device `cpufreq-cpu0` |
| Frequency, limits, governor | `scaling_*_freq`, `cpuinfo_*_freq` and `scaling_governor` in `cpufreq/policy0` |
| Load, memory, uptime | `/proc/loadavg`, `/proc/meminfo`, `/proc/uptime` |
| Wi-Fi signal and quality | the row of the interface in `/proc/net/wireless` |
| Power state of the Wi-Fi chip | `device/power/runtime_status` of the interface |

The reader opens regular files for reading only, reads at most 4 KiB of each, and reports a value as `absent`, `ambiguous`, `unreadable` or `malformed` rather than guess. Devices are found by their type, not by their number. It never asks for the network name, the access point, or a hardware or IP address, and `/proc/net/wireless` contains none.

A read can still block: `/proc/net/wireless` waits for locks of the network stack and asks the Wi-Fi chip. The agent therefore reads Wi-Fi on a thread of its own, every 30 s.

`runtime_status` is the power state of the SDIO device, not the 802.11 power save mode. Reading the latter needs nl80211, so `power_save` in the JSON is always `null`.

### Forbidden

These need a bench unit that may be lost, an oscilloscope on the rail, a temperature probe on the chip and Jakub's written approval. No tool in this repository does any of them:

- **voltages and regulators**: MT6395 registers over I²C, `regulator` debugfs, `regulator-*-microvolt` in the device tree. The range allowed for `VPROC` is a limit of the PMIC, not a safe range for the CPU;
- **clocks**: PLL registers, `clk` debugfs;
- **CPU frequency**: `scaling_setspeed`, `scaling_min_freq`, `scaling_max_freq`, `scaling_governor`, or a changed frequency table;
- **thermal protection**: trip points, `mode`, `policy`, `emul_temp`, `cur_state` of a cooling device, `CONFIG_THERMAL_EMERGENCY_POWEROFF_DELAY_MS`;
- **raw access**: `/dev/mem`, `/dev/i2c-*`, `devmem`, `i2cset`;
- **amplifier**: Safe Mode off, volumes above the [caps](audio.md#device-tree), or the chip's own thermal thresholds.

A wrong voltage or a disabled trip point can destroy the chip at once, and a reboot does not undo that.

## Expected values

### Measured [P]

All from the former USB bench unit, with almost nothing running and no audio. The room temperature was not recorded, so these numbers are not a heat rise.

| Value | Reading | Source |
|---|---|---|
| SoC temperature | 32.984 and 33.12 °C | [two snapshots](home-assistant.md#with-a-real-home-assistant-core) |
| SoC temperature | 32.306 to 32.713 °C within 33 s | [19 December 2026](home-assistant.md#live-readings-on-the-former-usb-bench) |

That is about 52 °C below the 85 °C trip.

### Estimated, not measured [U]

| Value | Expectation | Based on |
|---|---|---|
| SoC temperature at idle | follows the room, so a few degrees higher in a warm room | the readings above |
| SoC temperature with voice, playback or a bright ring | higher than at idle; by how much and how fast is unknown | nothing measured |
| Throttling | never in normal use. If it happens, look for a cause before anything else | the distance to 85 °C at idle |
| Heat soak limits, 60 and 55 °C | half way between idle and throttling; a starting point, not a finding | the two numbers above |
| Wi-Fi signal, available memory, noise floor | no expectation | nothing measured |

Replace the estimates with the results of the [bench protocol](#bench-protocol).

## The `telemetry` command

```sh
opendot-peripherals telemetry
```

It prints one JSON object and exits. `--interface NAME` chooses another Wi-Fi interface; `--sysfs DIR` and `--proc DIR` read a copied tree. A value that cannot be read is an object such as `{"error":"absent"}`. The exit code is 0 when every value could be read, 1 when at least one could not (the JSON is still complete) and 2 for a wrong option; `power_save` does not count.

`headroom_millidegrees` is the distance to the passive trip. `throttled` is true while the cooling device limits the CPU. If the cooling device cannot be read, it is false only when the highest allowed frequency equals that of the hardware, and otherwise an error.

## Entities in Home Assistant

```sh
opendot-agent serve … --diagnostics /sys
```

| Name | Platform, object id | Properties | Sent when it changes by |
|---|---|---|---|
| SoC temperature | `sensor`, `soc_temperature` | °C, one decimal | 0.5 °C |
| Thermal throttling | `binary_sensor`, `thermal_throttling` | device class `problem` | any change |
| Heat soak | `binary_sensor`, `heat_soak` | device class `heat` | any change |
| Wi-Fi signal | `sensor`, `wifi_signal` | dBm | 3 dB |
| Memory available | `sensor`, `memory_available` | % of the memory Linux has | 2 points |
| Acoustic noise floor | `sensor`, `noise_floor` | dBFS, one decimal | 1 dB |

All six are diagnostic entities. The uptime is not among them because the agent always sends it. Without `--diagnostics` nothing changes: no entity, no thread, no file opened.

**How often.** The agent reads the system every 10 s and the Wi-Fi signal every 30 s. A number is sent at most once per 60 s and only when it moved by the step in the table since it was last sent. A yes/no value, and a change to or from "unknown", is sent at the next look, at most 5 s later. A quiet Echo therefore adds no rows to the recorder.

**Unknown** means that there is no current value: a failed reading, a system value older than 45 s or a Wi-Fi value older than 100 s. "Unavailable" still means that the connection is gone.

**Thermal throttling** stays on for 60 s after it was last seen, so that short episodes are visible. The kernel can throttle and stop between two looks; such an episode is missed.

**Heat soak** turns on after 300 s at 60 °C or more and off after 600 s below 60 °C that began with a reading below 55 °C. In between, the last side counts. After a start it is off as soon as one reading is below 55 °C. Until then it is unknown, or on after 300 s of heat, however long the temperature stays between the two limits. A gap of more than 60 s in the readings starts over.

### Effect on the room temperature

With both `--diagnostics` and `--sensors`, throttling and heat soak count as [load](sensors-ha-entities.md#when-it-is-trustworthy). An unknown value of either counts too. The room temperature is then not trustworthy, and it stays so until `load_settle` has passed. An SoC sensor that cannot be read makes the room temperature unknown. So does an Echo that settles between 55 and 60 °C after a start of the agent, until one reading is below 55 °C and `load_settle` has passed. Without `--diagnostics` the room temperature works as before.

With both options there are two entities for the same temperature: `cpu_temperature` from `--sensors`, which reports every change, and `soc_temperature`, which is filtered.

### Noise floor in Home Assistant

The agent never listens to measure this. It reads a small file that `acoustic-emi-diag --report` wrote from a recorded capture:

```sh
opendot-agent serve … --diagnostics /sys --acoustic-report FILE
```

```
noise_floor_dbfs = -72.31
measured_at = 1766400000
```

The value is unknown without the option, without the file, with any other content, with a time more than 300 s in the future, and 24 hours after the capture. It is one old measurement, not a live level.

## Looking at a capture: `acoustic-emi-diag`

The tool runs on a PC, works on files only and opens no device. Audio never goes into this repository: `target/` and captures stay local, and the tests make their signals in memory.

```sh
cd tools/acoustic-emi-diag
cargo build --locked --release
target/release/acoustic-emi-diag idle.raw --raw S32_LE --rate 96000 --channels 6
```

It reads WAV files (16, 24 or 32 bit PCM, 32 bit float) and raw samples, 1 to 16 channels, 8 to 192 kHz, 2 to 120 s. `--help` lists the options, `--json` prints one JSON object. Neither output contains a file name. The exit code is 1 when a supplied amplifier setting is outside the limits and 2 for an error.

### What it measures

Every level is relative to full scale, where **a full-scale sine is 0 dBFS**. The convention matters: `micprobe` gives the RMS of the same sine as −3.01 dB.

| Metric | Definition | Limits |
|---|---|---|
| Noise floor | median power of 100 ms frames, after removing the DC offset | a sound shorter than half of the capture does not count; a burst that falls into most frames does, and so does constant hum |
| A-weighted | the same median over frames of 0.25 to 0.5 s after the IEC 61672 curve | dBFS(A) |
| dBA | the A-weighted level plus 94 dB minus `--sensitivity` | an estimate, and only with a sensitivity measured for that microphone; otherwise `null` |
| DC offset | mean of the samples, as a part of full scale | |
| Clipping | samples at full scale, their ratio and the longest run | |
| 50 and 60 Hz hum | fundamental within ±1 % and eight harmonics, each above 10 times the noise around it | "present" needs the fundamental or two harmonics; 300 Hz belongs to both and decides nothing. It is part of both totals, so the two totals must not be added |
| Impulses | 1 ms blocks more than 10 dB above the median block, in the difference of neighbouring samples | up to 50 ms long; weaker bursts are missed |
| Period of the impulses | from 8 impulses with 80 % regular gaps, 10 ms to 1 s | |
| Like Wi-Fi beacons | a period within 1 % of 102.4 ms | says only that the period fits. The cause has to be shown by comparing captures |

**Comparing.** `--baseline quiet.raw` measures a second capture of the same layout and prints the change of the noise floor, the A-weighted level and the impulses per second. Record the baseline with one thing different, for example without Wi-Fi traffic.

**Amplifier.** `--amp-controls FILE` takes the output of `od-alsactl get` for the five controls and checks them against the [limits](audio.md#device-tree): Safe Mode on, Digital Volume at most 67, Speaker Volume at most 1, both ramps on. A missing control gives "incomplete", never "within limits", and a file without its last line end is refused. What Safe Mode does inside the chip is not documented [U]. The temperature of the MAX98396 is not measured: the driver does not report it, so the output says so.

**Heat.** `--telemetry FILE` takes the output of `opendot-peripherals telemetry` from the time of the capture and shows the headroom of the SoC, not of the amplifier.

## Bench protocol

Not run yet. It has two parts:

- **[Temperature](#temperature)** writes no setting. It shares an Echo and needs it undisturbed, so it runs under the lock.
- **[Noise, hum and Wi-Fi bursts](#noise-hum-and-wi-fi-bursts) is blocked.** A capture needs mixer writes, and no reviewed tool here makes one that can be analysed. The reasons are in that section.

Both need Jakub's approval. Take the lock first:

```sh
tools/echo-lock.sh root@ECHO acquire "<agent> · power and noise diagnostics"
```

Write `Start` with the way back to #1 first. The way back for the temperature part: stop the started commands and delete the files in `/tmp`; a reboot does both. It does not cover a mixer write. Release the lock and write `Done` at the end.

Stop at once and release the lock if the SoC reaches 70 °C, the Echo reports throttling, a command hangs, or something smells or feels hot.

### Preparation

1. Note the unit's name from the state board, the image, the power supply, the room temperature from a separate thermometer and how long the Echo has been on. Leave out addresses and serial numbers.
2. Put the ARM64 `opendot-peripherals` into `/tmp`, which is in RAM. Do not install anything.
3. Run `telemetry` once. Every value should be a number; write down each error.

### Temperature

1. Idle: `telemetry` once a minute for 30 minutes, from a shell script on the PC, not from an agent.
2. Active: the same during ordinary use that has passed its own bench check. **No artificial load and no playback for this test while playback is disabled in the image.**
3. Cooling: the same for 60 minutes after the activity.
4. Record the lowest, median and highest temperature, frequency, throttling and signal for each phase, and the time until the temperature is within 1 °C of idle.

The heat soak limits should lie above the highest normal active temperature and well below 85 °C. Change them only with these numbers.

### Noise, hum and Wi-Fi bursts

**Do not run this part yet.** At idle the four `CHn_ASI_EN` switches and the routes to all six channels are off ([mic.md](mic.md#what-is-known-and-how)), so a capture without mixer writes would be digital silence. These writes would be needed:

| Controls | For |
|---|---|
| `CH1_ASI_EN Switch` to `CH4_ASI_EN Switch`, `O26 I42 Switch` to `O29 I45 Switch` | the three microphones and the unwired channel 3 |
| `O30 I40 Switch`, `O31 I41 Switch` | the speaker reference on channels 4 and 5 |

The reviewed [session wrapper](ul9-energy.md#session-wrapper) makes only the first eight, verifies them and puts them back, but it runs only `ul9-energy`, which prints statistics and saves no samples. **Never set these switches by hand.** The part can start when a capture tool exists that

- writes and restores the settings like that wrapper, and has a way back for when it is killed or the power fails;
- records 20 s into a file in `/tmp`, readable only by its user;
- has passed its own review, and Jakub has approved the recording.

The rest of this section is the plan for that day. The mute rules are in [mic.md](mic.md) and [ul9-ram-bundle.md](ul9-ram-bundle.md). Everyone in the room has to know about the recording. Captures stay on the bench PC and are deleted after the analysis.

Check `available_kib` in the output of `telemetry` first. Six channels at 96 kHz and 32 bits need 2.3 MB per second, so 20 s take 46 MB of RAM. Stop unless at least three times that is free.

**Record into `/tmp` and copy the file afterwards.** Sending it over Wi-Fi during the capture creates the bursts that the test looks for.

Three captures of 20 s each, with the Echo in the same place and the room quiet:

| Capture | Condition | Question |
|---|---|---|
| `quiet` | no traffic besides the idle connection | noise floor, hum, DC offset |
| `wifi` | a steady transfer to the Echo, started before the capture | bursts from Wi-Fi |
| `power` | another power supply or another socket, Wi-Fi idle. Only on a unit whose power Jakub has agreed to cut; it is a new boot, so repeat `quiet` afterwards | hum from the supply or the mains |

```sh
acoustic-emi-diag wifi.raw --raw S32_LE --rate 96000 --channels 6 --baseline quiet.raw --telemetry telemetry.json
```

**Do not take the Wi-Fi interface down for a baseline.** It is the only way into an Echo without USB. "Quiet" here means connected but idle, so beacons are still received. A capture with the radio off needs a separate reviewed plan with an automatic way back.

How to read the result:

- Channels 0 to 2 are the microphones, 3 is not wired and 4 and 5 are the speaker reference ([mic.md](mic.md)). Without the last two routes, 4 and 5 are zero. Interference on channel 3 as well did not come through a microphone.
- Hum that is as strong in every channel comes from the supply or the ground. Hum in the microphones alone may be sound in the room; repeat it with the Echo in another place.
- Bursts that appear only in `wifi` are coupled from the radio or its supply. A period of 102.4 ms in both captures is consistent with beacons.
- Digital silence in a microphone means mute or a broken capture. It is not a low noise floor.
- `playback` captures wait until playback has passed its own [bench checks](audio.md). They then also need `--amp-controls`.

Repeat each capture three times. Report a difference only if it is larger than the spread of the repeats. Put the numbers into the PR, never the audio.

For the noise floor in Home Assistant, choose one microphone and pass the time of the capture:

```sh
acoustic-emi-diag quiet.raw --raw S32_LE --rate 96000 --channels 6 --channel 0 --report noise --captured-at "$CAPTURED_AT"
```

## Integration 2/2

Merge notes for the integration branch, checked on 22 December 2026 with `git merge-tree`:

- The branch is based on `t3-hp/sensors-ha-entities` at `dbe8ac8`, which already contains `t3-hp/production-integration` at `10de157`. Merge the base first.
- `main`, `accelerometer`, `room-temperature`, `media-player-sink`, `improv-ble`, `audio-dsp-aec`, `rust-speaker-dsp` and `ultrasound-presence` merge without a conflict in the text.
- `integrated-v1-candidate`, `speaker-output` and `timers-alarms-chimes` conflict in `agent/src/api.rs` or `agent/src/main.rs`, some also in `README.md`. The base branch alone conflicts in the same files. In `api.rs` keep the lists of all features; in `main.rs` keep all options and the rule that `--proc` needs `--sensors` or `--diagnostics`.
- Take `c3ceecb` from `t3-hp/kernel-dts-upstream-polish` (set and clear registers of the AUXADC) before anybody uses thermistors together with these diagnostics. The diagnostics themselves do not need it.
- After the merge, check that no two entities share an object id, then run the tests below. A change to `S60opendot-agent` that adds `--diagnostics` is a separate step with its own bench check.
- There is no new dependency, kernel patch, device tree change or image change.

## Tests

```sh
cargo test --locked -p opendot-peripherals -p opendot-agent
cargo test --locked --manifest-path tools/acoustic-emi-diag/Cargo.toml
cargo build --locked --target x86_64-unknown-linux-musl -p opendot-agent
tools/ha-core-telemetry-check.sh target/x86_64-unknown-linux-musl/debug/opendot-agent
```

| Test | Shows |
|---|---|
| `peripherals/tests/telemetry.rs` | every value, missing, wrong, truncated and random content, a pipe in place of a file, no address or network name in the output |
| `peripherals/tests/telemetry_heap.rs` | repeated reading allocates nothing |
| `agent/src/telemetry/tests.rs` | entities, steps and intervals, field numbers, stale values, the report file. No test blocks a read |
| `tools/ha-core-telemetry-check.sh` | Home Assistant Core 2026.12.2 in a container without a network: option off, on, together with `--sensors`, and off again. About 20 minutes |
| `tools/acoustic-emi-diag/tests` | each metric against a signal with a known answer, damaged files, both outputs and the report |

They do not show how the Echo behaves: no real sensor, Wi-Fi chip, microphone, heat or interference is involved.
