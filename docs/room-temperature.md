# Room temperature

How the Echo Dot 5 (`cannoli`) can measure the temperature of the room, what Amazon's published source says about it, and the OpenDot parts that are ready to integrate. They are **not in the image**: no build option adds the kernel patch, the device tree nodes or the tool until a bench check on an Echo has passed.

| Part | Where |
|---|---|
| Kernel patch, device tree patch, config fragment | `buildroot/board/cannoli/room-temp/` |
| Library and command line tool | `tools/room-temp/` |

**Status, 22 December 2026: nothing here has run on an Echo.** The patches compile, the estimator passes tests against fake files and a simulated thermal model, and the default offset is not calibrated for any OpenDot unit.

## In short

- The board has no digital room sensor. It has five 100 kΩ thermistors (NTCs) on the SoC's ADC. The best known proxy for the room is `ap_ntc0`, which sits a few degrees above it.
- Amazon's kernel source contains **no** room temperature formula. It contains weighted, filtered estimates of the *enclosure surface* temperature, which protect the user's hand, and an empty mailbox into which a closed userspace program writes the ambient value.
- OpenDot therefore uses its own estimate: `room = ntc0 − offset`, with the offset measured once per unit, and marks the value as not trustworthy during warm-up and for 100 minutes after playback.
- On the one public log we could check, a fixed offset stays within 0.44 °C of the reference thermometer 95 % of the time. That is one unit in one room, with an offset fitted to the same log and a reference thermometer that was not calibrated.

## Evidence levels

| Mark | Meaning |
|---|---|
| **Source** | Read in Amazon's published GPL source or device tree, or in the Linux source |
| **Field** | Measured by third parties on their own units, not by us |
| **Inferred** | Our conclusion from the above |
| **Bench** | Unknown until somebody reads it on the unit |

### Sources

Amazon's notice page <https://www.amazon.com/echonotices> links to the source [index](https://fireos-audio-src.s3.amazonaws.com/3kHx7XdMvEyjQugkSg3dXgwmva/index.html). Two of its archives were read:

| Name here | Archive | SHA-256 |
|---|---|---|
| early | [`Echo_Dot_5th_Gen_src-6.5.5.5-20221208.tar.bz2`](https://fireos-audio-src.s3.amazonaws.com/9lHdZCY30PaWdDYfPSPshpVeVj/Echo_Dot_5th_Gen_src-6.5.5.5-20221208.tar.bz2) | `22986807e8c1fe8fdaab9d896947cd5d0a45177347f20831c89ef5261b6cb281` |
| late | [`Echo_Dot_5th_Gen_src-6.5.7.1-20251027.tar.bz2`](https://fireos-audio-src.s3.amazonaws.com/3WgbToHV7S7jS5mFOD3fNTnRUN/Echo_Dot_5th_Gen_src-6.5.7.1-20251027.tar.bz2) | `3393f3db981e6ce64a4bb034788a0afac37b76eef11519be59683bfaf67e3852` |

Paths below are relative to `kernel/mediatek/5.4/` in the archive, and `DTS/` stands for `arch/arm/boot/dts/mediatek/`. Line numbers are those of the late archive unless marked "early". The archives cover the kernel (Linux 5.4) and part of U-Boot. Neither contains the userspace thermal programs or the amplifier codec drivers.

Field data comes from [TECHO5 issue 885](https://github.com/HuskerMinion/techo5/issues/885), its [log](https://github.com/user-attachments/files/36327929/techo5-885-kitchen-thermal-log.csv) (SHA-256 `1be9fa397fb1d692c54ac9f9aba2e60bdd355de529d3c9722ebaec85eee703a6`) and TECHO5 at `690de1b37226`. The log has no licence, so it is not copied here; only our statistics about it are.

## Temperature sources on the board

### Thermistors

`DTS/cannoli-cheesecake.dtsi` l.106–158 (**Source**). All five are Murata NCP03WF104 (100 kΩ at 25 °C) with a 100 kΩ pull-up to 1.8 V.

| Sensor | AUXADC channel | GPIO62 | Reads (**Field**, second unit in issue 885) |
|---|---|---|---|
| `ap_ntc0` | 0 | low | room + 5.5 °C, the closest and calmest |
| `ap_ntc1` | 0 | high | room + 13.8 °C |
| `ap_ntc2` | 1 | high | flat 24.52–24.62 °C for 37 hours |
| `ap_ntc3` | 2 | not used | room + 15.5 °C |
| `ap_ntc4` | 3 | not used | room + 16.2 °C |

GPIO62 drives an analog switch. Amazon models it as a fixed regulator, `therm_sel` (l.53–61, active high), and waits 5 ms after each change (`drivers/hwmon/ntc_thermistor.c` l.720–760).

**Conversion.** The ADC has 12 bits over 1500 mV (`drivers/iio/adc/mt6577_auxadc.c`). The driver turns the voltage into a resistance, `R = 100 kΩ · V / (1800 mV − V)`, and looks the temperature up in the Murata table with linear interpolation. Amazon's table has 1 °C steps (`drivers/hwmon/ntc_thermistor.c` l.152), mainline's has 5 °C steps. It does not use Steinhart–Hart or a beta formula. From these numbers (**Inferred**):

- one ADC step is about 0.02 °C near 25 °C, and one whole millivolt about 0.05 °C, so resolution is not the limit;
- mainline's coarser table reads up to about 0.16 °C high in the middle of an interval, so an offset measured under Fire OS or TECHO5 is slightly off under OpenDot;
- the ADC saturates at about −6 °C, so a broken or missing thermistor looks like −6 °C. OpenDot refuses anything below −5.5 °C.

**`ap_ntc2` is probably not a temperature (Inferred).** It stays flat while the others move by degrees, on both units reported in issue 885, and its 24.57 °C is what a fixed 100 kΩ resistor would give (25.0 °C) if the ADC read 1.0 % high. The device tree also names channel 1 as the ADC's reference input, with `expected-divider-voltage-raw = <900>` (l.418–423), and half of 1.8 V is 900 mV. The property name says raw, but the driver converts the 900 from millivolts to counts when it starts (`drivers/iio/adc/mt6577_auxadc.c` l.394–395). What channel 1 carries with GPIO62 low stays open (**Bench**). If the 1 % is right, `ap_ntc0` reads about 0.45 °C low on that unit. A constant error of this kind disappears in the calibration offset.

Amazon's thermistor driver reads the RAW value, which skips the reference correction (l.234–279), so stock readings are not gain corrected either (**Source**).

**Where the thermistors sit on the board is not published.** The [Brian Dorey teardown](https://briandorey.com/post/echo-dot-5th-gen-smart-speaker-teardown), [iFixit](https://www.ifixit.com/Guide/Amazon+Echo+Dot+5th+Generation+Motherboard+Replacement/168416) and the device tree do not say, and we did not get to the FCC internal photos. Only the temperatures suggest that `ap_ntc0` is the farthest from the heat.

### Everything else

| Source | What is known | Use for the room |
|---|---|---|
| Five TI TMP108 (I2C0 `0x4b`; I2C3 `0x48`, `0x49`, `0x4a`; I2C4 `0x48`) | **Source:** enabled in the shared file (l.847, l.895–911, l.964) and in the HVT and EVT board files; both DVT board files disable all five (`DTS/cannoli-dvt-plastic.dts` and `-aluminum.dts` l.126–144). Mass production (PVT) has no published file. **Inferred:** absent on retail units | None; not in our device tree. **Bench** confirms |
| SoC, six sensors, `soc_max` / `cpu-thermal` | **Source.** 33.0–36.6 °C in the log; follows the CPU load within seconds | Reported next to the estimate, never part of it |
| Amplifier die (MAX98396 or TAS2764, I2C3 `0x38` or `0x3e`), stock zone `amp_temp` | **Source** for the zone; the codec driver behind it is not in the archives. **Field:** 28–37 °C in whole degrees. The mainline drivers offer no die temperature reading | Whole degrees and self-heated: unusable |
| Wi-Fi MT7663, stock zone `wifi_temp` | **Source** (`amazon_wifi_temp_sensor.c`): whole degrees, reads 0 on failure. **Field:** 40–46 °C. The mainline SDIO driver exposes none | None |
| Accelerometer | Its bus is disabled in Linux and belongs to a DSP (l.857–860) | None |
| LED driver (LP5036 or alternatives), light sensor (TSL2540), microphone ADCs (TLV320ADC5140 or alternatives) | No temperature reading in any driver or device tree node found | None; LEDs only add heat |
| INA231 current monitor (I2C3 `0x40`) | **Source:** disabled in the shared file (l.886). Measures current, not temperature | A possible load signal, not needed |

Amazon buys several parts from more than one maker (U-Boot `include/amz_boardid.h` lists LED, amplifier and ADC alternatives). The list has no temperature sensor, and no published `cannoli` board file changes the thermistors, so they need no variant handling (**Source**). The case does matter to Amazon's own formula: plastic and aluminium boards have different coefficients.

## What Amazon's software does

### Surface temperature: published

`drivers/thermal/amazon_virtual_sensor_thermal.c` (early archive only), `virtual_sensor_get_temp()` l.259–341. For each thermistor *i* with offset, α and weight *w*, in thousandths:

```
first reading:  x_i = T_i − offset_i
then:           x_i = (α_i · (T_i − offset_i) + (1000 − α_i) · x_i) / 1000
result:         T   = Σ w_i · x_i / 1000
```

It runs every 15 seconds (`DTS/cannoli_cheesecake_thermal_zones.dtsi` l.70–130), so α corresponds to a time constant `τ = −15 s / ln(1 − α/1000)`. Coefficients of the DVT board files (HVT and EVT have the same for `ap_ntc0`), as subtracted; `ap_ntc2`, Wi-Fi and SoC have weight 0 there:

| Estimate | `ntc0` offset °C / τ s / weight | `ntc1` | `ntc3` | `ntc4` |
|---|---|---|---|---|
| plastic, case (bottom) | 28.8 / 875 / 0.346 | 64.2 / 3743 / 0.029 | 79.4 / 32 / −0.035 | −35.9 / 15 / 0.463 |
| plastic, skin (top) | 25.9 / 72 / 0.853 | 114.0 / 247 / −0.342 | 39.6 / 275 / 0.276 | weight 0 |
| plastic, back | 36.8 / 42 / 0.135 | 48.6 / 2493 / 0.052 | 72.3 / 28 / −0.006 | −63.5 / 12 / 0.366 |
| aluminium, case | 20.6 / 8 / 0.679 | 51.1 / 142 / 0.086 | 80.3 / 12 / −0.352 | 17.9 / 11 / 0.555 |
| aluminium, skin | 22.6 / 6 / 0.957 | 52.5 / 63 / 0.109 | 80.0 / 73 / −0.544 | 35.9 / 7 / 0.451 |
| aluminium, back | 23.3 / 6 / 0.804 | 45.7 / 63 / 0.200 | 82.5 / 61 / −0.521 | 31.7 / 7 / 0.477 |

**These are not room temperatures.** The device tree labels them "bottom" and "top", their zones trip at 60 °C critical, and the weights do not add up to 1. Applied to the public log, they read between 5.3 °C (aluminium skin) and 15.8 °C (plastic back) above the reference thermometer.

Two details matter to anyone who reuses the code: the range check at l.300 asks for `<= min && >= max`, which can never be true, and a filter value of exactly 0 counts as "no reading yet". There is no warm-up curve and no term for the speaker, LEDs or Wi-Fi with a weight other than zero.

### Room temperature: not published

`drivers/thermal/amazon_ambient_temp_sensor.c` (early only, 292 lines) registers `amazon,ambient_temp_virtual_sensor`. Userspace writes a number and an accuracy label, and readers get the number back. The driver computes nothing, no `cannoli` device tree uses it, and the late archive does not have it.

Amazon says the Dot has a [built-in ambient temperature sensor](https://digprjsurvey.amazon.com/csad/help/node/TIIep5gHBA4pyAiRbh) and gives no accuracy that we found. The analysis in issue 885 (**Field**, not checked by us) attributes the value to the closed program `atsd` with `libambienttemp.so` and a TensorFlow Lite model of 215 inputs: averages over 60–7200 seconds, playback and LED state, and board parts.

OpenDot does not copy, run or disassemble that program or its model. So the exact stock room formula stays unknown, and its polling period, warm-up handling and accuracy with it.

## OpenDot's estimate

```
x_i  = EMA(T_i, τ_i)            gain 1 − exp(−Δt / τ_i), or T_i itself when τ_i = 0
room = Σ w_i · x_i − offset     Σ w_i = 1
```

Because the weights add up to 1, a room that gets one degree warmer raises the result by one degree, and the offset holds all steady self-heating. The default is `w_ntc0 = 1`, τ = 0 and an offset of 5.5 °C marked as uncalibrated.

### Why not more terms

Fitted on the public log (1969 matched samples, 37 hours, one unit). "Other half" fits on one half of the log and tests on the other, in both directions:

| Model | RMS °C | 95 % within °C | RMS on the other half °C |
|---|---|---|---|
| `ntc0 − 5.546` | 0.233 | 0.44 | 0.204 / 0.287 |
| `ntc0 + 0.445 · (ntc4 − ntc0) − 10.311` | 0.211 | 0.39 | 0.189 / 0.261 |
| `ntc0 + 0.586 · (ntc3 − ntc0) − 11.355` | 0.195 | 0.34 | 0.188 / 0.242 |

The second thermistor gains 0.02–0.04 °C, and its sign is the opposite of what self-heating predicts: a hotter board should lower the estimate. That points to a delay in that room rather than to physics, so it is not the default. The configuration file can express it for a unit with its own data.

### Self-heating after load

In the log of issue 885 the offset of `ap_ntc0` rose from about 5.5 to 6.1 °C, with the peak 15 minutes *after* the music stopped, and took about 100 minutes to fall back. The log has only about an hour of playback. The TECHO5 maintainer saw up to about 1 °C of error during music on another unit, and about 0.1 °C on average and 0.3 °C at worst when quiet, with an offset well below 5.5 °C that also grew when the Dot was busy. So the offset must be measured on each unit, under the software it will run.

OpenDot does not try to subtract this heat. It has no model of it that was tested on hardware, and a wrong correction looks as credible as a right one. The estimator reports a state instead:

| State | When |
|---|---|
| `warming_up` | uptime below 6000 s |
| `load_settling` | under load, or less than 6000 s of known quiet since the last load, unknown state or gap over 900 s |
| `load_unknown` | the caller does not know whether there is load |
| `settled` | none of the above |

The result is `trustworthy` only when it is `settled` and calibrated. On the public log the settled samples have an RMS error of 0.227 °C and the others 0.271 °C. The 6000 s for warm-up are taken over from the recovery after playback; nobody has measured a cold start.

### What accuracy to expect

About ±0.5 °C on a calibrated, idle unit, from one third-party log (**Inferred**). It also answers slowly: when a window was opened in that log, `ap_ntc0` followed with a time constant of roughly 20–25 minutes, and the error reached 0.7 °C. Sunlight, a wall, a shelf or a draught change the offset, so calibrate the unit where it stands and again after moving it. `CPU temperature` cannot replace any of this.

## Kernel and device tree

Linux 6.12 already has the drivers: `mt6577_auxadc`, `io-channel-mux` with `gpio-mux`, and `ntc_thermistor` with a table for this Murata part. Amazon's `virtual_sensor` is not ported.

**`0024-iio-adc-mt6577_auxadc-expose-raw-and-scale.patch`.** The mainline ADC driver only offers PROCESSED values, and the IIO multiplexer only forwards RAW and SCALE, so a thermistor behind the switch could not be read. The patch adds RAW and SCALE and keeps PROCESSED. Amazon's 5.4 driver offers the same three attributes.

**`dts-mt8519-amazon-cannoli-add-board-thermistors.patch`.** One `gpio-mux` on GPIO62, one `io-channel-mux` each for channels 0 and 1, and five thermistors. Both multiplexers share one mux control, which the kernel locks during a read, so two readers cannot switch the input under each other. Every thermistor gets a thermal zone, `ap-ntc0-thermal` to `ap-ntc4-thermal`, because hwmon numbers change between boots and zone names do not. The zones have no trips and no polling: they cannot throttle or shut down the system, and the ADC only runs when somebody reads.

**`linux-room-temp.fragment`** enables the drivers.

**The ADC is shared with the SoC temperature sensor.** The thermal controller starts its own conversions through the set and clear registers of `AUXADC_CON1` (`auxadc_thermal.c` l.991–1004), while mainline `mt6577_auxadc.c` changes the same register by reading and writing it back (l.125, l.141). A write that lands between the two could restore a stale bit for channel 11. In the worst case one false `cpu-thermal` value above 105 °C powers the Echo off, because the zone is polled every second and has a critical trip (`mt8519-amazon-common.dtsi` l.120–136). This has not been seen: Amazon's 5.4 kernel has the same two code paths and reads all five thermistors every second, and `soc_max` stayed between 33.0 and 36.6 °C for the 37 hours of the public log. OpenDot's patch `0023` removes the race: the driver now uses the set and clear registers as well, so it never writes a stale bit. It is a hard requirement for these parts, and it is still untested on an Echo. OpenDot reads the thermistors only when asked, so one reading a minute keeps the exposure far below Amazon's.

Without the kernel patch there is one fallback: hold GPIO62 low with a GPIO hog and connect `thermistor-0` straight to channel 0. That loses `ntc1` and `ntc2` and keeps the default estimate.

Checked offline on 22 December 2026, on Linux 6.12.120 with the echo64 and OpenDot patches:

- both patches apply without fuzz, and `checkpatch.pl --strict --no-signoff` reports nothing (the patches carry no `Signed-off-by`);
- the five drivers involved compile with `W=1` without a warning. A whole kernel image was not built;
- the device tree compiles. `dtc` prints the same warnings as before the patch, and `dt-validate` finds nothing in the new nodes.

## The tool

`tools/room-temp/` is a Rust crate with its own workspace, so it does not touch the root `Cargo.toml`. It has no dependencies; only its tests use `opendot-peripherals`, to check that the agent's copy of the calibration and the estimator gives the same results. It reads sysfs and `/proc/uptime` and writes nothing.

```
opendot-room-temp read   [--sysfs DIR] [--proc DIR] [--config FILE] [--loaded yes|no]
opendot-room-temp watch  [the same] [--interval 1..600] [--count N]
opendot-room-temp status [--sysfs DIR] [--proc DIR] [--config FILE]
```

`read` prints one JSON line, `watch` one every interval (60 s by default). `status` lists what the kernel offers. `read` exits with 1 when there is no estimate and still prints the readings; wrong arguments exit with 2.

| JSON field | Meaning |
|---|---|
| `room_temperature_c` | the estimate, or `null` |
| `state`, `calibrated`, `trustworthy` | as above |
| `weighted_c`, `offset_c` | the sum before the offset, and the offset |
| `sensors` | each thermistor in millidegrees and °C, or its error |
| `cpu_c` | `cpu-thermal`, for information |
| `adc_gain_error_percent` | what `ntc2` implies about the ADC if it is a 100 kΩ reference; for information, never applied |
| `uptime_s`, `error` | uptime; why there is no estimate |

The configuration has one `key = value` per line and no comments:

| Key | Default | Meaning |
|---|---|---|
| `offset` | 5.5 | °C; setting it marks the unit as calibrated |
| `warm_up`, `load_settle` | 6000 | seconds |
| `smoothing` | 0 | time constant of a filter on the result, seconds |
| `ntc0.weight`, also `ntc1`, `ntc3`, `ntc4` | `ntc0` = 1 | must add up to 1 |
| `ntc0.time_constant` and so on | 0 | seconds |

An unknown or repeated key, a value out of range or a term for `ntc2` is an error, not a warning. A failed reading or a gap of more than 900 s restarts the filters.

The library also has Amazon's surface formula (`virtual_sensor`), to compare readings with the stock zones. The estimate does not use it.

```
cd tools/room-temp
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release --target aarch64-unknown-linux-musl
```

`tests/simulation.rs` runs the estimator against a made-up thermal model. It checks the logic (warm-up, load, recovery, a changing room), not the accuracy on an Echo.

## Integration checklist

In this order, once the other threads have released the files:

1. **Kernel.** Patch `0023-iio-mt6577-auxadc-use-set-clear-registers.patch` must be in `buildroot/patches/linux/`: without it a reading can disturb the SoC temperature sensor and power the Echo off (see [above](#kernel-and-device-tree)). Move patch `0024` there; its number is reserved. Apply the device tree patch with `patch -p1 -F0` from the repository root, **before** the [accelerometer](accelerometer.md)'s, because both change the lines around `sound-card`. Append the fragment to `linux.fragment`. Delete the applied copies, and put the new DTB hashes into `tools/test-check-chosen.sh` and `docs/buildroot.md`. `tools/test-sensor-patches.sh` checks the order and compiles both device trees.
2. **Upstream register.** `docs/upstream.md` has the rows for the kernel patch, the device tree, and the facts taken from Amazon's GPL-2.0 kernel source. Change "not in the image" there. Sending patch `0024` upstream needs Jakub, who adds `From` and `Signed-off-by`.
3. **Library.** Move `estimator`, `calibration` and `sensors` into `peripherals/` and use its `files` and `Error`; the interfaces match. Remove the crate's own `files.rs`, `error.rs` and `Cargo.lock`.
4. **Agent**, `agent/src/sensors.rs`: raise `COUNT` and add an entity next to `CPU temperature`, which stays as it is:

   | Field | Value |
   |---|---|
   | `object_id` / `name` | `room_temperature` / `Room temperature` |
   | `unit` / `device_class` / `decimals` | `°C` / `temperature` / 1 |
   | category | none; it is a measurement of the room, unlike the diagnostic CPU sensor |

   Start one more `sensors.sample(...)` closure that owns an `Estimator`. Return `None` unless the estimate is `trustworthy`, so that Home Assistant shows "unknown" instead of a wrong number. The closure passes the time since its previous run as `elapsed`.
5. **Load.** Pass `loaded: Some(true)` while audio plays or the LED ring is bright for more than a moment. After a start the agent knows nothing about earlier load, so its first call passes `None`. From then on `Some(false)` counts towards `load_settle`. A caller whose very first call says `Some(false)` claims that there was no load before it; the tool's `--loaded no` does that.
6. **Calibration file.** Keep it per unit, for example `/data/opendot/room-temp.conf`, copied by stage 1 to `/etc/opendot/` like the other OpenDot files. Never put it in the image: the offset belongs to one unit.
7. **Documents.** Link this page from `docs/peripherals.md` and `README.md`.

## Bench check

Not done. It needs Jakub's approval, the Echo rules in `CLAUDE.md` and a `Start` and `Done` comment in issue #1.

### Under TECHO5, read-only

These commands only read, change nothing and need no way back. They need no new software, because the Fire OS kernel has the stock zones.

```
for i in 1 2 3 4 5; do
  for z in /sys/class/thermal/thermal_zone*; do
    case "$(cat $z/type)" in ap_ntc*|soc_max) echo "$(cat $z/type) $(cat $z/temp)";; esac
  done
  sleep 60
done
find /proc/device-tree/ -name 'tmp108@*' | while read -r n; do echo "$n $(tr -d '\0' < $n/status)"; done
hexdump -C /proc/device-tree/skin-virtual-sensor/zone-list/ap_ntc0
```

Leave out the `*_virtual` zones: every read of them advances Amazon's filters. Do not dump the whole device tree or paste it anywhere: it holds the serial number.

| Question | Answer that confirms this page |
|---|---|
| Are the TMP108 fitted? | every node says `disabled`. If one says `okay`, stop and extend the device tree first |
| Is `ap_ntc2` a reference? | it stays within 0.1 °C while the others move |
| Plastic or aluminium coefficients? | second value `0x0000652c` (25900) is plastic, `0x00005848` (22600) aluminium |
| Do the readings have the order of the table above? | `ap_ntc0` lowest of 0, 1, 3 and 4 |

### Under OpenDot, first boot with the patches

The new kernel and device tree are a risky change: follow the reviewer, Echo lock and way-back rules in `CLAUDE.md`, and use only the normal signed update into the inactive slot with its boot and health trial. The way back is the previous slot. Somebody must be next to the Echo: a false critical temperature would power it off, and without USB only cutting the power brings it back. No regular reading of the thermistors may start automatically before step 3 has passed.

The image does not contain the tool until step 3 of the integration. Until then copy the static binary to `/run` with `scp`; it disappears at the next boot. After that, reading is all that is left:

```
dmesg | grep -iE 'auxadc|ntc|mux|thermal' | tail -40
opendot-room-temp status
opendot-room-temp watch --interval 60 --count 30
```

1. All five zones exist and none reads near −6 °C.
2. `ntc0` and `ntc1` differ, and after a cold start they agree with the TECHO5 readings within about 1 °C. If they are swapped, the switch works the other way round. If they are equal, it does not switch, and the default estimate may silently use `ntc1`, which is about 8 °C warmer. Do not calibrate before this step passes.
3. `cpu-thermal` and its six values stay plausible while `watch --interval 1 --count 300` runs. This is the test of the shared ADC described above. A jump of more than 5 °C, a read error or a shutdown means: go back to the previous slot and do not integrate the patches as they are. Patch `0023` was meant to prevent exactly this, so first check that the running kernel has it.
4. The multiplexer's channel 0 on `adc-mux-1` (`reference`), as RAW × SCALE, shows what channel 1 carries with GPIO62 low.

### Calibration

You need a reference thermometer good to ±0.3 °C or better. Hold the Echo lock from step 2 to the end of each run, because another agent's sound, update or reboot would spoil it.

1. Put the Echo where it will stay. Put the thermometer 20–50 cm away at the same height, out of the sun and not above the Echo. Close windows and leave the heating steady.
2. Leave the Echo on for at least 2 hours without sound or bright LEDs. Then run `opendot-room-temp watch --interval 60 --count 60 --loaded no` and note the thermometer every 10 minutes.
3. `offset = mean of weighted_c − mean of the thermometer`. Write `offset = <value>` into the unit's file.
4. Repeat on another day at a room temperature at least 3 °C away. If the two offsets differ by more than 0.5 °C, the fixed offset is not enough: keep both logs and fit the weights instead.
5. Load test, with Jakub's agreement because it makes noise: 30 minutes of music at usual volume, then 2.5 hours of silence, logging every minute throughout. Repeat with the LED ring at full brightness and no sound. Read off the largest error and the time until it stays below 0.3 °C, and set `load_settle` to that time.
6. Cold start, with Jakub's agreement because it needs the plug: leave the Echo without power for 2 hours, start it and log for 3 hours. Set `warm_up` the same way.

Keep the logs out of the repository unless they are free of names, addresses and serial numbers.

## Open questions

| Question | Closed by |
|---|---|
| Position of each thermistor | opening a unit, or FCC internal photos |
| Offset, warm-up and recovery times under OpenDot, whose idle load differs from Fire OS | calibration, steps 2 to 6 |
| What channel 1 carries with GPIO62 low, and whether `ntc2` can correct the ADC gain | bench check under OpenDot, step 4 |
| ADC shared with the SoC thermal controller | bench check under OpenDot, step 3 |
| The stock room formula | not published; not pursued |
