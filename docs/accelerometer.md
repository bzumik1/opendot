# Accelerometer

The Echo Dot 5 (`cannoli`) has a hardware accelerometer, and Amazon's tap gestures use it. The only published probe found an ST LIS2DH12 at address `0x19` on `i2c2`. That was another person's Echo; nobody has read the chip on an OpenDot unit yet.

Mainline Linux 6.12 already drives this chip, so OpenDot needs a device tree change, a small detection patch and two config options. None of it is in the image, and nothing here has run on an Echo. The mainline driver reports acceleration but **no taps**; see [Tap detection](#tap-detection).

## What is known

| Question | Answer | Source |
|---|---|---|
| Is there an accelerometer? | Yes | Amazon: ["The new generation also adds an accelerometer to enable new tap gesture controls"](https://press.aboutamazon.com/au/2022/9/amazon-introduces-upgraded-echo-devices-plus-improvements-to-echo-studio-audio-nz) |
| Which bus? | `i2c2` at `0x10013100`, SCL on GPIO66, SDA on GPIO67 | Amazon's Linux 5.4 device tree, below |
| Which chip and address? | ST LIS2DH12 at `0x19`; nothing at `0x18` | [TECHO5 #1060](https://github.com/HuskerMinion/techo5/issues/1060#issuecomment-7815555499), one unit, 17 December 2026 |
| Is there a second source? | Probably the ST LIS2DW12 | #1060 reports both names in the stock DSP firmware. OpenDot has not checked that. Amazon's U-Boot does list the accelerometer among the parts with several sources |
| Interrupt pin | Not known | No source names one |
| Supply | Not known. The chip answered in #1060 with no DSP firmware running | #1060 |
| Orientation | Not known | No source gives one |

`WHO_AM_I` `0x33` is also the ID of the LIS3DH and LIS2DE12 ([LIS3DH](https://www.st.com/resource/en/datasheet/lis3dh.pdf), [LIS2DE12](https://www.st.com/resource/en/datasheet/lis2de12.pdf)). The firmware strings are what point to the LIS2DH12.

### Amazon's sources

Amazon publishes the kernel and U-Boot sources of the [Echo Dot 5 and Echo Dot 5 with clock](https://fireos-audio-src.s3.amazonaws.com/3kHx7XdMvEyjQugkSg3dXgwmva/index.html). Four archives were read: releases 6.5.5.5 (2022) and 6.5.7.1 (2025) for both models.

| Archive | SHA-256 |
|---|---|
| `Echo_Dot_5th_Gen_src-6.5.7.1-20251027.tar.bz2` | `3393f3db981e6ce64a4bb034788a0afac37b76eef11519be59683bfaf67e3852` |
| `Echo_Dot_5th_Gen_Clock_src-6.5.7.1-20251027.tar.bz2` | `2b45aaa420ff9852815730dbf8a7ea3cd3154d435a6d95db626d8a43b77d72af` |
| `Echo_Dot_5th_Gen_src-6.5.5.5-20221208.tar.bz2` | `22986807e8c1fe8fdaab9d896947cd5d0a45177347f20831c89ef5261b6cb281` |
| `Echo_Dot_5th_Gen_Clock_src-6.5.5.5-20221207.tar.bz2` | `1ec7cd781bc571bd0c0c0fa18082454ce9c88bcfe83982917f4edd275e8c734f` |

In `kernel/mediatek/5.4/arch/arm/boot/dts/mediatek/cannoli-cheesecake.dtsi`, line 857 of 6.5.7.1 and line 866 of 6.5.5.5:

```dts
&i2c2 {
	/* Will be used by DSP to directly access accelerometer */
	status = "disabled";
};
```

The file is identical in the clock and non-clock archives of each release, so the wiring is the same for both models. The HiFi DSP reads the chip, which is why Amazon's kernel has no accelerometer node and no accelerometer driver enabled.

`bootloader/mediatek/u-boot/include/amz_boardid.h` in 6.5.7.1 has `HW_PART_SOURCE_TYPE_ACCEL_DRV` in `hw_part_sources_t`, next to the ADC, amplifier and LED driver, which are all known to vary between units. It does not list the vendors.

### Everything else on the board

| Place | Devices in Amazon's device tree | Accelerometer or tap? |
|---|---|---|
| `i2c0` | LED drivers, TMP108 | no |
| `i2c1` | none | no |
| `i2c2` | disabled for Linux, used by the DSP | **yes** |
| `i2c3` | MAX98396 or TAS2764, INA231, TMP108 | no |
| `i2c4` | TLV320ADC5140 or AK5704, TSL2540, CPLD, TMP108 | no |
| SPI | disabled, test devices only | no |
| CPLD (`cpld45575`) | 10 lines: buttons, mute, ADC reset, interrupt status | no |
| GPIO | no line named for an accelerometer. GPIO12 and GPIO61 are inputs with a pull-up and no name | unknown |

Tap does not come from the other sensors. Amazon lists "tap gestures, ultrasound motion detection" as separate features in the same press release, the TSL2540 is a light sensor and the TMP108 a thermometer.

Amazon's [help page](https://digprjsurvey.amazon.co.uk/csad/help/node/TuZOXliWxqinuMRSS3) offers tap gestures on the "Echo Dot (5th Generation or later)" to end calls, dismiss timers and pause media. Its list for snoozing alarms leaves out the Echo Dot 5. [echo64](https://github.com/b0bs0n/echo64) lists a "tap-to-snooze accelerometer" as unwired hardware of the clock model.

Public teardowns were checked only through search summaries, which name no accelerometer. The FCC internal photos were not found.

### The two chips

| | [LIS2DH12](https://www.st.com/resource/en/datasheet/lis2dh12.pdf) | [LIS2DW12](https://www.st.com/resource/en/datasheet/lis2dw12.pdf) |
|---|---|---|
| `WHO_AM_I` (`0x0f`) | `0x33` | `0x44` |
| Address with SA0 low / high | `0x18` / `0x19` | `0x18` / `0x19` |
| Output rate | 1 Hz to 5.3 kHz | 1.6 Hz to 1.6 kHz |
| Single and double tap in hardware | yes, `CLICK_CFG` `0x38` to `TIME_WINDOW` `0x3d` | yes, `TAP_THS_X` `0x30` to `WAKE_UP_THS` `0x34` |
| Interrupt pins | 2 | 2 |
| Temperature sensor | yes; `st_accel` does not expose it | yes; `st_accel` does not expose it |
| Supply | 1.71 to 3.6 V | 1.62 to 3.6 V |

## Kernel and device tree

The files in `buildroot/board/cannoli/accelerometer/` are not used by any build yet.

| File | Applies to | What it does |
|---|---|---|
| `0001-misc-cannoli-board-probe-detect-the-accelerometer.patch` | Linux 6.12.120 with the echo64 drop-ins | Reads `WHO_AM_I` at `0x19` and enables the matching node |
| `0002-arm64-dts-mediatek-cannoli-describe-the-accelerometer.patch` | this repository, `-p1` from its root | Enables `i2c2`, adds both chips as disabled nodes and fixes the bus numbers |
| `linux-accel.fragment` | the kernel configuration | Enables `st_accel` over I2C |

- **No new driver or binding.** `st_accel` supports `st,lis2dh12-accel` and `st,lis2dw12`, and both are in `Documentation/devicetree/bindings/iio/st,st-sensors.yaml`.
- **Detection.** With the wrong compatible, `st_accel` in 6.12 only warns about the ID and then reports wrong values. `cannoli-board-probe` already picks the fitted LED driver, amplifier and ADC, so it picks the accelerometer too. It does so last, after sound is up, and a failure only logs a line. A stuck bus can delay it by one I2C timeout of 2 s.
- **Bus numbers.** Linux numbers buses in the order they appear, and `i2c2` comes first. Without aliases the CPLD would move from `3-0008` to `4-0008`, and the agent, the UL9 tools and the docs use the old name. The aliases keep the numbers 0 to 3 and give the new bus 4. The accelerometer is therefore `4-0019`.
- **Left out on purpose.** `interrupts`, `vdd-supply`, `vddio-supply` and `mount-matrix` are optional in the binding, and no source gives their values. Linux uses dummy regulators and an identity matrix.

### What the driver gives

- `in_accel_{x,y,z}_raw`, `_scale`, `sampling_frequency` and `mount_matrix` under `/sys/bus/iio/devices/iio:device*`, with `name` `lis2dh12_accel` or `lis2dw12`.
- Ranges of ±2, 4, 8 and 16 g. The default is ±2 g.
- On the LIS2DH12 the driver leaves the chip in its normal 10-bit mode, so readings move in steps of 4 mg (0.04 m/s²).
- Each axis read wakes the chip, waits for two samples and powers it down. At the default 1 Hz, one reading of three axes takes about 6 s. At 100 Hz it takes about 60 ms. The three axes are never sampled at the same moment, so this suits orientation and slow movement, not taps.

### Tap detection

`st_accel` implements no IIO events, so it offers neither single nor double tap. The generic interface exists (`events/in_accel_gesture_singletap_en` and `_doubletap_en`), but in 6.12 only the BMA400, ADXL380 and BMI323 drivers use it. `opendot-accel watch-tap` reads that interface. With today's driver it ends with `unsupported` and exit code 3.

Ways to get taps, in order of preference:

1. **Interrupt.** Find which SoC pin the chip's INT1 or INT2 reaches, then add tap events to `st_accel`. This is the option that could go upstream. It needs writes to the chip and to pin settings on the bench, so it needs its own reviewed plan.
2. **Software detection.** Read all axes through the IIO buffer with a high-resolution timer trigger and look for short peaks. It needs no interrupt pin, but it wakes the CPU at the sampling rate and needs `IIO_BUFFER`, `IIO_CONFIGFS`, `IIO_SW_TRIGGER` and `IIO_HRTIMER_TRIGGER`.
3. **Polling the chip's click registers from user space.** #1060 proposes this. It cannot run while `st_accel` owns the chip.

## The `opendot-accel` command

`tools/accel/` is a separate crate with its own `Cargo.lock`. It is not part of the root workspace.

```sh
opendot-accel status
opendot-accel read
opendot-accel watch-tap --count 5 --timeout 60 --debounce-ms 200
```

- `status` reports the device, its settings and which tap events the driver offers. A missing or unbound chip is a normal answer: `"present":false` and exit code 0.
- `read` prints raw values, acceleration in m/s² after the mount matrix, and the magnitude. `at_range_limit` is true when an axis is at or within 4 raw counts of the end of its range; the LIS2DH12 in 10-bit mode never goes above 2044.
- `watch-tap` prints one JSON line per tap and a summary at the end. It turns on the tap events that were off and turns them off again when it stops, also after SIGINT, SIGTERM or SIGHUP. SIGHUP stops it even under `nohup`. It notices within a second when the driver goes away.
- `--root DIR` before the command reads another tree, for tests.

| Exit code | Meaning |
|---|---|
| 0 | done |
| 1 | read error or unexpected value |
| 2 | wrong arguments |
| 3 | `read` or `watch-tap`: no accelerometer or no driver bound; `watch-tap`: no tap events |

Errors are one JSON line on stderr. The device is found by the driver's `name`, never by number, and two matches are an error. `read` checks the settings before and after the samples and refuses the reading if they changed.

## Checked without an Echo

Nothing below touched a real chip. The kernel was built with GCC 13.3, not Buildroot's compiler.

| Check | Result |
|---|---|
| `checkpatch.pl --strict --no-signoff` on both patches | no errors, warnings or checks. The patches carry no `Signed-off-by`; that line is Jakub's to add |
| `W=1` build of `cannoli-board-probe`, `drivers/iio/accel/` and `drivers/iio/common/st_sensors/` | no warnings |
| `mt8519-amazon-cannoli.dtb` and `mt8519-amazon-cannoli-ro.dtb` | no warnings with the kernel's own `make mediatek/<name>.dtb`. With `W=1` the echo64 nodes warn as before, the new ones do not |
| Crate: `fmt`, `clippy -D warnings`, tests natively and as static ARM64 under QEMU | pass |
| Patched kernel in a QEMU ARM64 guest with lockdep, on simulated I2C buses | see below |

The guest used the patched `cannoli-board-probe`, the real `st_accel` and the ARM64 `opendot-accel`. The I2C buses and chips were a small test driver that only answers register reads and writes. echo64's MediaTek firmware call at boot was removed, because QEMU has no such firmware.

| Guest | Result |
|---|---|
| `0x33` at `0x19` | LIS2DH12 bound as `4-0019`; `read` took 6.1 s at 1 Hz and 0.09 s at 100 Hz |
| `0x44` at `0x19` | LIS2DW12 bound as `4-0019`, scale `0.009571` |
| nothing at `0x19`, unknown ID, or a bus error | one log line; ring, amplifier and ADC still detected |
| no I2C aliases | accelerometer on bus 0 and the CPLD's bus at 4 instead of 3, which is why the aliases are needed |
| unbind and rebind of `cannoli-board-probe` | accelerometer goes away and comes back |
| a test IIO device that sends tap events | `watch-tap` prints them, and turns the events off after a count, a timeout and SIGTERM; it ends with `gone` when the driver is unbound |

## Integration

The accelerometer thread could not edit the files below because other threads were changing them.

1. Copy patch `0001` to `buildroot/patches/linux/` under the next free number (`0018` at `d6509d4`).
2. Apply patch `0002` with `patch -p1` from the repository root. `docs/upstream.md` calls the echo64 files unchanged; amend that line.
3. Add the lines of `linux-accel.fragment` to `buildroot/board/cannoli/linux.fragment`. A separate fragment would also need changes in `linux-inputs.sh`, which accepts only known fragments, and in the defconfig.
4. Delete the three files from `buildroot/board/cannoli/accelerometer/` once they are applied.
5. Add this row to `docs/upstream.md`. `CLAUDE.md` wants it in the PR that adds the patches, so do it before this branch becomes a PR:

   > | echo64 (same commit) | OpenDot patch `0018-misc-cannoli-board-probe-detect-the-accelerometer.patch` to `drivers/misc/cannoli-board-probe.c`, and the `i2c2` bus, both ST accelerometer nodes and I2C aliases in `mt8519-amazon-cannoli.dts`. Mainline `st_accel` is unchanged. | GPL-2.0-only | `buildroot/patches/linux/`, `buildroot/board/cannoli/echo64/dts/` | no (needs Jakub) |

6. Make the crate a member of the root workspace: move `tools/accel/` to `accel/`, add it to `members` in the root `Cargo.toml`, and delete its `Cargo.lock` and its `[workspace]` and `[profile.release]` sections. Update the root `Cargo.lock`, add `accel` to the list in `tools/ul9-loopback.sh` and `accel/**` to the paths in `.github/workflows/image.yml`. The agent then uses it as a path dependency. Do not copy its modules into `peripherals/`: `kernel.rs`, `files.rs` and `error.rs` exist there with different contents. If the crate stays separate, add CI steps like those for `tools/micprobe`.
7. Set `sampling_frequency` to 100 at startup, in the init script or the agent. Neither the driver nor `opendot-accel` does it.

### Home Assistant

| Entity | ESPHome type | Source | When |
|---|---|---|---|
| Acceleration X, Y, Z | `sensor`, unit `m/s²`, state class `measurement`, diagnostic | `accel::read` | after the bench check |
| Tap | `event` with types `single` and `double` | `watch::run` or `tap::Monitor` | after a driver offers tap events |

- The acceleration sensors fit `agent/src/sensors.rs`: three more rows in `ENTITIES` and a third `sample` thread. Home Assistant has no device class for acceleration, so leave it empty.
- Do not add the acceleration sensors when `accel::status` returns `Absent` or `Unbound`, and do not add the tap event when both `TapSupport` flags are false.
- An `event` entity suits a tap better than a `binary_sensor`, because a tap has no "off" state. The agent does not serve event entities yet.

## Bench check

This needs an image with the changes above. The current image removes `i2c2` from the device tree, so there is nothing to read before that. The kernel and device tree change is a risky change under `CLAUDE.md`: it needs a review, and it goes only into the inactive slot with the usual boot trial. The way back is the previous slot, but [recovery-limits.md](recovery-limits.md) says that a working rollback on the current bench unit is not proven. The test waits until that is settled or Jakub accepts the risk.

The steps only read, except step 4, which changes a setting that a reboot resets. Once a driver offers taps, `watch-tap` in step 7 also switches its tap events on and off again. Take the Echo lock first and post `Start` and `Done` on issue #1.

1. **Chip ID.** The kernel reads it at boot:

   ```sh
   dmesg | grep -iE 'accelerometer|WhoAmI|10013100|st-accel'
   ```

   Expected: `detected accelerometer: ST LIS2DH12` or `ST LIS2DW12`. `unknown accelerometer, WHO_AM_I 0x..` means a third source: record the value and stop. `no accelerometer detected: -6` means nothing answered at `0x19`. `WhoAmI mismatch` must not appear.

2. **Binding and bus numbers.**

   ```sh
   cat /sys/bus/i2c/devices/4-0019/name
   readlink /sys/bus/i2c/devices/4-0019/driver
   cat /sys/bus/i2c/devices/3-0008/name /sys/bus/i2c/devices/2-0038/name
   ```

   Expected: `lis2dh12_accel` or `lis2dw12`, a driver link, the CPLD at `3-0008` and the MAX98396 at `2-0038`. Check that buttons, mute, the ring and the light sensor still work.

3. **Settings.** `opendot-accel status` shows `"present":true`, scale `0.009806` (LIS2DH12) or `0.009571` (LIS2DW12) and both tap events `false`.

4. **Faster sampling.**

   ```sh
   for d in /sys/bus/iio/devices/iio:device*; do
     case "$(cat "$d/name")" in
     lis2dh12_accel|lis2dw12) echo 100 > "$d/sampling_frequency"; cat "$d/sampling_frequency" ;;
     esac
   done
   ```

5. **At rest.** Put the Echo on a level table, touch nothing and run `opendot-accel read` ten times. The magnitude should be close to 9.81 m/s². ST gives a typical zero-g offset of ±40 mg (0.4 m/s²) per axis, so accept 9.0 to 10.6. `at_range_limit` must be `false`. One axis should carry nearly all of it; if gravity is spread over two, the board is mounted at an angle.

6. **Orientation.** Read once upright, once upside down, and once on each of four sides. Write down which raw axis shows about +9.8 each time: that is the axis pointing up. Work out the `mount-matrix` rows from it so that +Z is up when the Echo stands normally, and add the property to both nodes. A matrix with a determinant of −1 means two axes were mixed up; `opendot-accel` refuses it.

7. **Tap.** `opendot-accel watch-tap --timeout 5` must end with `unsupported` and exit code 3. Once a driver offers tap events, run `watch-tap --count 10 --timeout 60` and tap the top ten times about two seconds apart. Expect ten `single` lines. Then repeat with ten double taps, and play music at normal volume for five minutes to count false taps.

8. **Finish.** Reboot to reset the sampling rate, release the lock and post the chip ID, the readings at rest and the orientation. Leave out serial numbers and addresses.
