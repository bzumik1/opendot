# LED ring, buttons, light sensor and temperature

The crate `peripherals/` is the Rust side of the "LED ring" and "Buttons, light sensor, thermal" steps of #21. It is a library for the agent and a small diagnostic command. Linux builds use `libc` for platform flags. The agent enables `improv-read` for profile validation using `sha2`. The separate `improv-store` feature adds `ring` for WPA2 profile storage. The diagnostic command reads sysfs and evdev and routes ring scenes to a simulation. The optional Linux library feature `ring-write` adds a sysfs writer. The shipping agent does not enable it. The agent read CPU temperature and both light channels in a [temporary Echo trial](home-assistant.md#live-readings-on-the-former-usb-bench). The agent uses simulated buttons and LEDs in [voice-peripherals.md](voice-peripherals.md).

```sh
opendot-peripherals inventory
opendot-peripherals inputs --seconds 60
opendot-peripherals simulate --ceiling 20 --mute off --voice streaming
```

- `inventory` prints one JSON object with the ring, the light sensor, the CPU zone and the input. A part that is missing or not as expected has an `error`, and the exit code is 1.
- `inputs` prints button and switch events. It does not grab the device, so other readers keep theirs.
- `simulate` reads the real ring and prints the writes the state would cause. `--ceiling` has no default, because no safe value is known. The mute state is `unknown` unless given, and then the ring is not used.
- `--sysfs DIR` makes `inventory` and `simulate` read a copy or a synthetic tree.

## Sources

Linux 6.12.120 with the echo64 patches of this repository, and a passive listing from one Echo on the USB bench with the LP5036 (2026-12-19). The IS31FL3246 side comes from the driver source only.

| | LP5036 | IS31FL3246 |
|---|---|---|
| Class names | `lp5036:ledmod_0` to `_11` (bench) | `is31fl3246:ledmod_0` to `_11`, plus a frame LED that is ignored |
| Driver | `lp50xx` | `is31fl3246_led` |
| `multi_index` | `green red blue` (bench) | `red green blue`; the driver applies `rgb-map` |
| Idle state | brightness 0, intensity `0 0 0` (bench) | brightness 255, intensity `0 0 0`: the probe sets the full PWM with the colours off |

On 20 December 2026 a [read-only Linux check](https://github.com/bzumik1/opendot/issues/1#issuecomment-7888974989) found `gpio-keys` on `event0` with physical path `gpio-keys/input0`, key bits 113, 114, 115 and 138 and switch bit 14. The initial listening windows were empty. A [follow-up on the running bench](https://github.com/bzumik1/opendot/issues/1#issuecomment-7889097747) captured three physical taps with service wiring disconnected. A nonexclusive evdev reader received one press and release for each key, each followed by `SYN_REPORT`. No repeats, dropped events or switch events appeared in that sequence.

| Button | Linux key code | Press to release in evdev | Interrupt count change |
|---|---:|---:|---:|
| Volume Up | 115 | 120 ms | +5 |
| Volume Down | 114 | 188 ms | +5 |
| Action | 138 | 246 ms | +2 |

The intervals come from kernel event timestamps and describe these taps only. The [input regression test](../peripherals/tests/input.rs) replays the event types, codes and values with a read boundary at each of the eleven possible splits. All 20 input tests passed on the host and under QEMU user mode for ARM64 and ARMv7. U-Boot samples the CPLD separately. This test does not establish Volume Up detection during boot.

For a passive snapshot with the [pinned bench connection](recovery-limits.md#current-bench-access), run

```sh
python3 -IB tools/bench-status.py --button-irqs opendot "$BENCH_KNOWN_HOSTS" "$BENCH_IDENTITY"
```

This reads the boot handoff and selected rows of `/proc/interrupts`. Compare snapshots within one boot with the same online CPUs. Interrupts do not count taps. The [CPLD driver](../buildroot/board/cannoli/echo64/patches/mt8519-612/drivers/gpio/gpio-amzncpld.c) polls held volume keys and can dispatch a mute-state interrupt on empty status to compensate for events missed while clearing the register. During the three taps the mute-state count increased by two, the mute-key count stayed unchanged and evdev delivered no switch change. Neither the interrupt counts nor this sequence establish mute polarity or microphone silence.

### Two physical Mute presses

In a [separate check](https://github.com/bzumik1/opendot/issues/1#issuecomment-7889177322) on the same day with only power connected, Linux reported two Mute presses 6.14 seconds apart. Each produced one key down (113), one switch change (14), key repeats and a key release. No events were dropped. The mute key and switch interrupt counts each rose by four. All twelve PCM substreams were closed before and after the check. The reader did not open audio.

| Press | Switch value | Key down to switch event | Key repeats |
|---|---:|---:|---:|
| First | 1 | 64.015 ms | 1 |
| Second | 0 | 63.802 ms | 2 |

These intervals measure the separation of two debounced Linux events. They cannot bound the delay from a physical press to microphone cutoff. The observer saw no red light before, between or after the presses. The cause remains open. The [board source](../buildroot/board/cannoli/echo64/dts/mt8519-amazon-cannoli.dts) removes the PWM node and the CPLD driver exposes `MUTE_PWM_L` as an input. Neither fact identifies what drives the light on this unit.

The input test replays all 18 records, including the repeat sync values, at all 17 read boundaries. With unverified polarity the raw switch changes but the microphone state stays unknown. See [microphone evidence](mic.md) for what still requires measurement.

### Comparing Mute with the LED ring

The archived Wi-Fi image's board DTB lists key 113 and switch 14 on separate active-low CPLD lines (3 and 4). It has no PWM node for a mute light. In TECHO5, `echod/internal/hardware/privacy/platform_donut.go` selects `noLED` for `dot && (donut || cannoli)`. The generic GPIO 88 brightness control from another platform is therefore no basis for driving a pin on Cannoli. These sources do not settle whether a separate indicator exists.

For an attended check with only power attached and **all USB and service wires disconnected**, use `opendot-peripherals mute-ring` after the [input precautions](mic.md#before-any-device-step). The program does not open a microphone or mixer and reads LED attributes without writing them. The program opens evdev without grabbing it. Opening the input and pressing keys can still cause kernel CPLD transactions.

1. Leave the buttons alone until `sample=0`. Observe the button and ring separately.
2. Tap Mute once. Wait for `sample=1` before the second tap. Observe both lights again.
3. Tap Mute once more and check for `sample=2` and the final `complete` line. The input wait budget is 60 seconds total. Use the [dedicated supervisor](bench-supervise.md#ring-observation-build) for timeout handling. A kernel read can remain stuck even after KILL. If the check ends early, the physical switch might remain toggled. The program never changes it back.

Each tap needs a press, one opposite switch edge and a release. Repeats are allowed. The program rejects event loss, other button events, unfinished packets at sampling, input queued during a scan, conflicting consecutive ring reads and changes of LED layout. Only a complete run with exit code zero compares all three samples.

- `switch` is the Linux switch bit. Its polarity remains unknown.
- `sysfs_nonzero` counts modules with nonzero brightness and at least one nonzero intensity. `sysfs_red_only` counts those with just red, using each module's own channel order.
- `sysfs_changed` and `sysfs_unrestored` count modules whose brightness or intensity differs from the initial sample after the first and second taps respectively. A nonzero count is an observation. There is no automatic repair.

The scans are sequential. They can miss brief changes or a lost hardware edge. The [driver cache](#what-sysfs-does-not-tell) cannot prove physical light output. This diagnostic covers the twelve ring modules only. It cannot determine microphone cutoff or inspect a separate button light. Tests use synthetic inputs and both simulated ring layouts. The earlier physical taps predate this command.

On 20 December 2026 the owner reported seeing no red light during the earlier two taps. Linux recorded switch values 1 then 0 during that check. In a separate attended run from RAM, the LP5036 baseline showed `switch=0 sysfs_nonzero=0 sysfs_red_only=0`. The 60 second window expired without a recorded tap. The supervisor reaped the observer with exit 1. No comparison was possible. The tracked interrupts, kernel log, boot and service PIDs were unchanged, all twelve PCM substreams were closed before and after, and the temporary files and lock were removed. The baseline cannot be paired with the earlier taps.

In a [second attended RAM check](https://github.com/bzumik1/opendot/issues/1#issuecomment-7891327354), the owner pressed Action. The Action interrupt count increased by two and both Mute counters stayed unchanged. The observer rejected the unexpected input sequence and the supervisor reported exit 1. This verifies refusal of Action on the board. It provides no evidence about Mute polarity or the ring response to Mute.

A [third attended RAM check](https://github.com/bzumik1/opendot/issues/1#issuecomment-7891409473) completed with two Mute taps. The LP5036 samples showed raw switch values 0, 1, 0. All twelve modules reported zero effective output at each sample. No brightness or intensity differed from baseline at either follow-up. Both Mute interrupt counters increased by four. Action and volume counts stayed unchanged. The supervisor reaped the observer with exit 0. The kernel log, boot, mounts and service PIDs were unchanged, all twelve PCM substreams were closed before and after, and RAM files and lock were removed. This measures cached values only. Neither switch polarity nor microphone cutoff was established.

The owner observed the top Mute button and the ring separately during the completed run. The button light followed the raw switch across all three samples on this unit. Microphones were never opened.

| Sample | Raw switch | Top Mute button | Ring by eye | Ring modules reporting light |
|---|---|---|---|---|
| Before | 0 | Off | Dark | 0 |
| After first tap | 1 | On | Dark | 0 |
| After second tap | 0 | Off | Dark | 0 |

### ARM64 checks of the Mute observer

The [Mute and ring test](../tools/input-probe/mute_ring.rs) runs the supervised CLI against Linux evdev and twelve LED class devices. Two separate QEMU boots expose one synthetic platform driver each. This exercises the same discovery checks as the CLI on the board, including the driver name and each module's channel order.

| LED controller | Driver | Channel order | Initial brightness | Initial intensity |
|---|---|---|---|---|
| LP5036 | `lp50xx` | green, red, blue | 0 | 0, 0, 0 |
| IS31FL3246 | `is31fl3246_led` | red, green, blue | 255 | 0, 0, 0 |

Each boot checks that Action aborts the observation. It then runs three pairs of Mute taps with one key repeat during the first tap and two during the second. A second evdev reader checks the press, switch edge, repeats and release for each tap. It must still report unknown microphone state. The test reproduces the observed event order and repeat counts without assuming the physical timing.

The three pairs differ in what happens to the LED cache. One leaves the cached values unchanged, one lights module 5 red and restores it, and one leaves that module red after the second tap. The last case must report `sysfs_unrestored=1`. The observer must leave the module alone so the test can inspect it before cleanup. The guest verifies the applied state and transfer count of every module. Only the fixture may write, with eight transfers to module 5 including cleanup. These tests cannot establish physical light output or mute polarity.

On 20 December 2026 both guest boots passed with six Mute taps, nine repeats, one Action refusal and zero observer writes per controller. A scratch IS31FL3246 fixture using the LP5036 channel order failed at the first changed sample. The observer counted one nonzero module and zero red-only modules. Restoring RGB passed. The host rejected 22 altered or mismatched reports, including swapped controller logs, missing supervisor exits and an unexpected observer write.

## Finding the devices

Nothing is found by its number, which depends on the probe order.

| Part | Found by | Refused |
|---|---|---|
| Ring | class names of one chip | a missing or extra module, both chips at once, modules of different controllers, another driver behind the name, a colour missing or twice in `multi_index`, `max_brightness` other than 255, an active LED trigger |
| Light sensor | IIO `name` = `tsl2540` | none or two, gain or integration time outside what the driver offers, name or settings changed during the reading |
| Temperature | thermal zone `type` = `cpu-thermal` | none or two, a value outside −20 to 150 °C, type changed during the reading |
| Buttons and switch | `phys` = `gpio-keys/input0`, host bus, keys 113, 114, 115, 138 and switch 14 | none or two; after the open, a node whose device number, name, `phys`, ID or capabilities differ from sysfs |

## Interface for the agent

- `opendot-agent serve --sensors` sends `thermal::read` and `light::read` to Home Assistant ([home-assistant.md](home-assistant.md#sensors)).
- `room`, `load`, `accel` and `tap` give the room temperature, the accelerometer and taps ([sensors-ha-entities.md](sensors-ha-entities.md)). `accel::Sensor::open` writes the sampling rate of the sensor and is the only one of them that writes.
- `telemetry` reads the SoC temperature, CPU frequency, throttling, load, memory and Wi-Fi signal, and never writes ([power-thermal-diagnostics.md](power-thermal-diagnostics.md)). `opendot-peripherals telemetry` prints them once as JSON.
- `ring::discover`, `light::read`, `thermal::read` and `input::discover` take a `Files`, which is `Tree::new("/sys")` or a synthetic tree.
- `input::Inputs` works on an `EventDevice`, which is `kernel::Evdev` or a synthetic device. After any error it stays closed and its mute state is `Unknown`; the agent has to look for the device again.
- `indicator::Indicator` shows a `scene::State` (mute, voice, volume) on a `Leds`. The simulated agent uses `simulate::SimulatedLeds`. The optional Linux adapter keeps its raw writes private.
- `Voice::from_phase` takes the phase names of the voice satellite (`Status::phase`, [voice-satellite.md](voice-satellite.md)) and whether the audio of the run is not yet, being or no longer captured. An unknown name gives `None`.
- `Volume::after` gives the new volume for a button event, in steps of 5 %. Nothing sets a real volume.

### Optional Linux ring writer

With `ring-write`, [PanelRing](../peripherals/src/sysfs_ring.rs) opens only the system LED class under `/sys`. The caller supplies the expected controller and a nonzero intensity ceiling. The agent passes the [approved ceiling](#measurements-still-needed) of 26 for the LP5036 and refuses the IS31FL3246, which has none. The caller must independently verify the board, current limits, mute polarity and exclusive use before enabling a physical panel.

Opening checks all twelve modules, the common parent and driver, the exact channel layout and resting values above, and all twelve `opendot_sync` markers. It opens both attributes per module without creating files or following final symlinks, checks the sysfs filesystem type, takes advisory locks, repeats discovery and checks device and inode numbers. Opening sends no LED requests. Subsequent transfers use the original descriptors. A short write fails without sending a suffix. Every new claim requires the original resting state, including the values of inactive channels. A non-cooperating writer can still race an operation.

Use `show` for scenes and `refresh` to repeat transfers while held. Both `probe` and `refresh` can write to the ring. Check `release` and retry on error. Dropping the owner makes one final attempt and cannot report failure. Abrupt termination can leave lights on. Neither the ceiling nor a successful write confirms electrical safety or emitted light.

### What the ring shows

The first matching row wins.

| State | Ring |
|---|---|
| mute `On` or `Unknown` | released: OpenDot's colours are taken back and nothing more is written |
| starting, requested or streaming, while the audio of the run is being captured: **ready to speak** | blue |
| volume changed | white; the caller decides for how long |
| awaiting the end, or all audio of the run is captured | cyan; the caller may dim it (`State::dim`) |
| otherwise, also a run that captures nothing yet | released |

- **The hardware mute indication is left alone.** While muted the ring gets no colour from OpenDot, not even an imitation of the mute light. The owner saw the top Mute button light up while the ring stayed dark in the [LP5036 check](#comparing-mute-with-the-led-ring). What drives that light remains unknown.
- The ring is taken only when every module is dark. If a module later holds something OpenDot did not write, the state is refused with `Busy`, that module is left as it is, and the others go back to their first state. This check and the write after it are two steps, so a change between them is not seen.
- `simulate --voice streaming` shows the ready state.
- A write error starts a release. If a transfer failed, including during a health check, release rewrites both attributes on that module even when the cache already shows its starting values. A failed release remains pending. A module that now shows a foreign state is left alone.
- Colours are mapped by name through each module's own `multi_index`.
- `--ceiling` limits brightness × intensity / 255 of each channel. Lighting sets intensity first. Release restores the zero part of the original dark state first. This means brightness for a module that started at zero brightness and intensity for a module that started with nonzero brightness and all colours off. It is a limit of the duty cycle, not of the current. Any nonzero colour stays at least 1.
- `physical_order` is `null`. Until the order is measured, the volume is an even brightness of the whole ring; `Order::measured` turns it into an arc.

### Inputs

- Capability and state queries must return enough bytes for the highest relevant code (18 for key 138 and 2 for switch 14), within the supplied buffer. A short reply could leave a missing bit looking clear. Invalid lengths prevent opening the reader or close it on resynchronization.
- `mute_press_seen()` records a press decoded during this read or carried in an incomplete packet, including records discarded after a loss. The panel uses this only to restrict voice. It cannot recover an event Linux never delivered. The ARM64 evdev tests exercise a press and release after queue overflow on two readers and check that the flag clears on the next clean read.
- Events are passed on at `SYN_REPORT`. After `SYN_DROPPED` the mute state is `Unknown` until the key and switch states have been read again; the differences then come as events after `Lost`. The last loss in the read must have a following report. Only then does the reader query the kernel at the end of the read. The snapshot supersedes the tail of the buffer, so old button and switch records cannot overwrite the fresh state. The key and switch queries are separate. Linux evdev and the simulator each flush queued events of the queried type. A short press between samples can still disappear.
- Only the switch reports the mute state. Between a switch record and its closing `SYN_REPORT`, `switch()` retains the last complete value for diagnostics. During that interval `mute()` returns `Unknown` if it was previously `Off`, and stays `On` if already muted. An empty nonblocking read cannot clear this restriction. A mute key event alone leaves that state unchanged. The separate `mute_key_active()` check includes both a held key and key events awaiting their closing report. The [simulated panel](voice-peripherals.md) uses it to block voice without assigning a polarity to the key. A switch value outside 0 and 1 closes the reader, clears held keys and makes mute unknown. The reader rejects the entire read, including earlier button reports in that buffer, even if the invalid switch event has no following sync. This check covers malformed input. It cannot detect a missing hardware event.
- The polarity of the switch is not measured ([mic.md](mic.md)), so the default polarity is `Unverified` and the mute state stays `Unknown`. The raw switch value is available.

### Light

`visible_raw` and `infrared_raw` are ADC counts, reported with `calibscale` (twice the analog gain, so 256 is 128×) and the integration time. **There is no lux value**: the driver has none, and no calibration of this sensor behind the Echo's cover is documented. Counts taken with different settings must not be compared. `at_register_limit` marks 65535; whether the ADC saturates earlier at short integration times is not known. The two channels are two reads, not one instant.

[Patch 0015](../buildroot/patches/linux/0015-iio-tsl2540-reject-incomplete-settings.patch) keeps the last gain and integration time that successfully started the ADC. If any configuration write fails, both settings and both raw readings return `EIO` until a complete configuration succeeds. A write to either setting retries the full sequence with the last successful value of the other setting. An integration time off the advertised millisecond grid is rejected before any transfer. A failure reading a channel invalidates that sample without changing the settings. The agent only reads the sensor. It publishes missing light values on error and does not attempt to reconfigure the device.

The [ARM64 guest](amp-probe.md#arm64-workqueue-test) registers a synthetic I²C adapter and a TSL2540 client. The Linux driver and IIO sysfs interface handle all reads and setting changes. The test adapter accepts a register change before reporting a transfer error. That models an ambiguous write. The Rust test checks each failed setting through sysfs and through the same `light::read` as the agent. This cannot detect an unreported chip reset or prove the response to illumination.

On 2026-12-20 the ARM64 test checked all six gain codes at 3, 5, 6, 10, 720 and 721 ms. For all 36 pairs it compared the simulated CFG1, CFG2 and ATIME registers with the requested settings and the values returned through IIO. The guest recovered after each of 16 configuration faults and two channel read faults. Each configuration retry changed only the other setting, so a failed request could not silently take effect on retry. The original driver reported a requested calibscale of 32 after the first write failed while the gain registers still encoded 256. Three separate guest kernels also failed the test as expected when modified to retain a failed gain, retain a failed integration time or silently round 10001 µs down to 10 ms.

### CPU temperature

[Patch 0016](../buildroot/patches/linux/0016-thermal-mt8519-report-all-sensors.patch) exposes a read-only `opendot_temperatures` attribute in the MT8519 thermal zone. It reads six registers in sensor order, applies the driver's calibration and writes six decimal millidegree values separated by single spaces and terminated by LF. The reads are sequential. A value outside −20 to 150 °C becomes `-274000`. The patch leaves the kernel temperature callback and trip points unchanged. Linux 6.12.120 returns the hottest valid value in `temp` or `ENODATA` when all six are invalid.

The agent requires six valid readings before publishing their maximum. A malformed scan or read error makes the CPU reading unknown. On an older kernel the agent can use `temp` until it encounters the new attribute. Once detected, even on a malformed first read, the agent requires the scan until the process exits. Each `inventory` invocation starts fresh. Its `cpu.six_readings` is true for a complete scan and false for the legacy maximum. A missing attribute at startup is indistinguishable from an older driver. A failed scan gives a CPU error. Neither interface detects a sensor stuck at a plausible temperature.

The [ARM64 test](../tools/thermal-probe/thermal.rs) uses a tripless Linux zone with the patched driver's conversion and sysfs code, synthetic calibration and memory-backed registers. On 2026-12-20 it rejected all 728 incomplete combinations of good, high and low readings and recovered after each one. The ordinary zone still reported 109925 millidegrees with another sensor invalid. Two modified kernels failed the test when an invalid value became zero or the last register was read from the wrong offset. This test exercises neither physical calibration nor cooling or shutdown.

## What sysfs does not tell

- Stock Linux queues RGB writes. The brightness store waits for the work, but both stores can report success when the transfer failed.
- [Patch 0014](../buildroot/patches/linux/0014-leds-cannoli-report-transfer-errors.patch) enables synchronous sysfs writes on Cannoli without LED triggers, for unbanked LP5036 modules and IS31FL3246 RGB modules only. It leaves the frame interface alone. A full write of `multi_intensity` or `brightness` now requires a successful blocking driver call, even for an unchanged request. A suspended or unregistering module refuses the store. A transfer error can leave some registers changed and the requested values cached. Reading them back cannot confirm light or darkness.
- IS31FL3246 can apply per-unit calibration after the application sets intensity. For synchronous RGB modules, patch 0014 now takes the smaller of the requested intensity and the calibrated output. With calibration enabled this is the minimum of the request, the request multiplied by the colour scale and divided by 127 (rounded down), and the colour limit. A scale of 255 could previously turn a request of 7 into 14. Lower calibrated values still apply. The frame interface and asynchronous modules retain the original calibration. This bound applies to the low-frequency PWM byte only. Global current settings, peak current and temperature still need independent verification.
- On synchronous LP5036 modules the driver sends the three colour bytes before applying nonzero brightness. For a request with zero brightness it sends zero first. If any transfer fails, it makes one more attempt to set that module's brightness to zero under the same controller lock and returns the first error. This avoids applying an increased brightness to stale colours before a successful colour transfer. It cannot make the four transfers atomic. A lit module can still show intermediate colours and even the final zero write can fail. The caller must retry release independently of the cached values.
- The LP5036 reports cached brightness. The Cannoli IS31FL3246 reads the register without regmap caching. On synchronous modules the read now returns a transfer error instead of the previous brightness. Both report cached intensities.
- The read-only `inventory` reports `ring.synchronous_writes` as true only when all twelve modules expose `opendot_sync` with exactly `1` and a line feed. With no markers it reports false. Mixed, malformed or unreadable markers fail the ring section. This capability says nothing about the safe current or ownership of the ring.
- Stock Linux 6.12.120 accepts negative and oversized `multi_intensity` values ([upstream.md](upstream.md)). OpenDot patch 0013 checks the complete whitespace-separated array against each LED's `max_brightness` before updating any component. This applies to every multicolor LED, including both ring variants. The library keeps its own 0–255 check. The register range gives no safe current ceiling.

## Tests

The [ARM64 amplifier test](amp-probe.md) also runs `tools/led-probe/` in the same Linux guest. PID 1 writes to the actual multicolor sysfs files of two synthetic RGB devices with maxima 255 and 31. Each accepted array must read back correctly and call the driver once. Each refused write must leave both the old array and the callback count unchanged. The callback is synchronous and has no bus. This test cannot detect I²C failures or verify physical colours.

On 2026-12-20 the guest passed 32 writes (five accepted and eleven refused per device). Stock 6.12.120 accepted `1 2 256` on the first device. The test also caught three deliberate changes to the patch in separate boots. A fixed limit of 255 let `1 2 32` through on the second device, removing the NUL check accepted a valid prefix followed by hidden data, and updating components during parsing changed the readback on refusal.

The same guest exercises the synchronous stores under fault injection. A blocking callback returns four errors across intensity, brightness and clearing both. Identical retries must reach it again. Two temporary kernels that discarded the intensity or brightness error each failed this test. Suspended devices refuse both attributes without a transfer.

The ARM64 calibration test checks all three colours, 256 input levels, 256 scale values and limits of 0, 17 and 255 in both synchronous and asynchronous modes. It checks disabled calibration separately. After one uncalibrated transfer the simulated IS31FL3246 enables scaling of 255, 100 and 127 and limits blue to 17. On the next brightness write the register bytes must be 11, 7 and 17 in green, red, blue order for the cached RGB request of 7, 14 and 21. A temporary kernel bypassing the synchronous clamp in the write callback failed on that transfer.

The LP5036 test checks 96 register writes across all 12 module addresses at brightness 1 and 0. It rejects module numbers −1 and 12, bank mode and a two-channel module before a transfer. In the sysfs fault test every one of the 16 injected LP5036 failures must trigger one zero write to the same module. Eight of these writes fail with a different error. PID 1 must still receive the original error on all 16 requests. Two temporary kernels failed the test when the zero write was removed or the original brightness-first sequence was restored. These register addresses do not establish physical positions on the ring.

The guest also runs the LP5036 and IS31FL3246 write callbacks from the patched sources with Linux regmap and a synthetic bus. It uses hardware module 3, the first logical module in the Cannoli DTS. Four requests per chip cover setting and clearing colour and brightness. Each request fails at every transfer in turn before a successful retry. The bus checks register order and bytes, including the IS31FL3246 update command. All 16 LP5036 and 12 IS31FL3246 errors must reach PID 1. An uncached IS31FL3246 brightness read fails once and recovers. A kernel that hid the read error failed this check. The guest supplies the device structures and synchronous flag directly. It does not test device discovery, chip initialization, physical I²C or emitted light.

[The ring test](../tools/led-probe/ring.rs) links the same Rust `Indicator` used by the agent. Its test adapter writes only to synthetic `lab-*` LEDs in this guest. Each of the 24 callbacks keeps an independent record of the last successful transfer. The test lights the full ring in the waiting colour, selects each module in turn and fails its first three attempts to clear. After each failure the sysfs cache must indicate darkness while the callback still reports the lit state. The other eleven modules must have returned to their original values. The fourth release must restore both attributes and another release must produce no more transfers. A separate write from outside the indicator must survive release and prevent a new claim. This checks the caller and the Linux LED class together. The simulated callbacks do not measure light or model a partial I²C transfer.

In a second phase the same guest runs `PanelRing` against the unprefixed synthetic platform panel after the input tests. Each controller passed in its own boot. The test verifies read-only admission, contention on the last attribute, a second owner, a dark foreign state, a lit foreign state, cyan at a synthetic ceiling of 20, refresh, mute and unknown-state release, 36 failed transfers per controller, reopening and release on drop. These are Linux LED class tests with synthetic callbacks. The ceiling of 20 is only a test value.

On 2026-12-20 both simulated rings recovered from 36 failed transfers each. In a separate boot, linking the guest with `opendot-peripherals` from `b36ac99` failed the assertion that release must still report an error during the injected failures.

`cargo test -p opendot-peripherals` uses synthetic sysfs trees and a synthetic evdev device: both chips, swapped devices, changes during a reading, I/O errors, lost events and a removed input. One test checks that `inventory` and `simulate` leave every file of the tree as it was.

On 2026-12-20 all 62 tests passed on native x86-64 Linux and under QEMU user mode for both musl targets. The five CLI tests launch the target binary themselves. Set the Cargo runner in the environment so those child processes use it too, even on hosts without binfmt registration. Runner arguments are separated by whitespace.

```sh
CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUNNER=qemu-aarch64 cargo test --locked -p opendot-peripherals --target aarch64-unknown-linux-musl
CARGO_TARGET_ARMV7_UNKNOWN_LINUX_MUSLEABIHF_RUNNER=qemu-arm cargo test --locked -p opendot-peripherals --target armv7-unknown-linux-musleabihf
```

For timed gestures, `Inputs::new_monotonic` requires a successful `EVIOCSCLOCKID` selecting `CLOCK_MONOTONIC`. Only this mode supports `read_timed`. Each event retains its own timestamp through the closing report, even across reads. Negative or malformed times and clock regression close the reader. A loss discards earlier gestures in that read. Resynchronization restores held and switch state without synthesizing timed edges.

The [ARM64 guest](amp-probe.md#arm64-workqueue-test) queues both edges of an Action tap, a 5.1 second hold and an authorization tap before reading each pair. The [Improv session](improv-ble.md) routes only the first gesture to Assist. After evdev overflow with Action held, the release alone cannot start Assist or reopen Improv. This test exercises Linux input and gesture routing without activating a microphone or Bluetooth controller.

The [ARM64 guest](amp-probe.md#arm64-workqueue-test) also runs [three evdev readers](../tools/input-probe/keys.rs) against a [synthetic Linux input device](../tools/input-probe/keys.c). The guest discovers the device via sysfs and opens three independent nonblocking descriptors. Two track the same switch at different times. The third uses unverified polarity and must keep mute unknown. The kernel queues overflow after 300 volume button cycles. The two readers must recover different switch states across an intervening change, with no replayed button edges. Both must see a fresh press. Unregistering the device while the button is down must wake all three clients, return `ENODEV`, clear held buttons and leave mute unknown. This exercises the evdev interface without testing a physical switch or the microphone gate.

On 2026-12-20 the Linux 6.12.120 guest passed with `INPUT-PASS clients=3 overflow=2 removed=3`. With the reader from `5aa1ba4`, the first recovery also delivered five stale volume presses and an Action press. The panel unit tests separately check that a press in the same read as unmuting cannot start a run and that recovering a held volume key cannot change volume.

The `inputs` command ran against the real `gpio-keys` and evdev of 6.12.120 in User Mode Linux: an incomplete `gpio-keys` at `event0` was skipped, switch changes arrived, and unbinding the driver ended the command with an error. The LED, IIO and thermal drivers were not exercised.

## Measurements still needed

All on a bench unit with a USB way back. The [current bench](recovery-limits.md#current-bench-access) no longer meets this condition. Steps 1 to 4 are read-only. A separately reviewed [temporary sensor check](bench-supervise.md#temporary-sensor-check) may verify transport at the current ambient light on the former bench without USB. It does not cover the lighting experiment in step 4 or authorize any of the other measurements.

1. `inventory` on an LP5036 and on an IS31FL3246 unit; compare with the table above.
2. `inputs` while each button is pressed, held and released, and while the mute button is pressed: the codes, the repeat, and which switch value means muted (proved by the microphones going silent, not by the light).
3. The ring and the mute light by eye and with `inventory` while the switch is on and off: which LEDs the hardware uses and whether sysfs shows it.
4. The light sensor in darkness, in room light and near a lamp. A lux value needs a reference meter, several light sources and both channels, through the cover.
5. Establish a physical ceiling on recoverable examples of both boards. Check the actual current-setting resistor and its tolerance with the board unpowered. Verify the stock calibration and register settings and the LED and supply-rail ratings. Measure peak and sustained whole-ring current and local temperature. Neither controller has a physical ceiling verified by measurement. The LP5036 has an approved one, based on the calculation below.
   - LP5036 sets channel current by `I = 105 × 0.7 V / RIREF`. The maximum is 25.5 mA, or 35 mA for VCC ≥ 3.3 V with the higher-current option selected by `CONFIG1` bit 1. The probe mask `0xfc` excludes bit 1, so it leaves that setting unverified. [TI datasheet, pp. 7, 18, 27 and 50](https://www.ti.com/lit/ds/symlink/lp5036.pdf)
   - IS31FL3246 sets `Imax = 78.25 × 0.97 V / RISET`. The global current setting scales that value by `GCCx / 256`. [Lumissil datasheet, Rev. E, pp. 4, 6–7, 12, 15–16 and 18](https://www.lumissil.com/assets/pdf/core/IS31FL3246_DS.pdf)
   - **Approved by Jakub on 22 December 2026, on this calculation and not on a measurement.** A ceiling of 26 of 255 for the LP5036. The ceiling limits the PWM duty, `brightness × intensity / 255`, so 26 is about 10.2 % duty.
     - Average current per channel is at most 25.5 mA × 0.102 = 2.6 mA, or 35 mA × 0.102 = 3.6 mA with `CONFIG1` bit 1 set.
     - The brightest scene lights two channels on each of the twelve modules (Waiting and the violet of a [timer](timers-alarms.md#ring)), 24 channels, so at most 63 mA, or 86 mA with the bit set. All 36 channels together stay at 94 mA, or 129 mA with the bit set.
     - It bounds the average current, not the peak. While a channel is on, it carries the full `RIREF` current, as with the stock firmware, because the resistor on the board sets it.
     - `RIREF` was never measured on a board. The maxima come from the device limits of the datasheet, not from the board.
     - The mainline `leds-lp50xx.c` of 6.12.120 resets the chip when it enables it and afterwards writes `CONFIG0` only. It never writes `CONFIG1`, and its register defaults give `0x3c`, which has bit 1 clear. The repository's kernel patches ([0013](../buildroot/patches/linux/0013-leds-multicolor-check-intensities.patch), [0014](../buildroot/patches/linux/0014-leds-cannoli-report-transfer-errors.patch)) and the [board probe](../buildroot/board/cannoli/echo64/patches/mt8519-612/drivers/misc/cannoli-board-probe.c) do not write it either. So the 25.5 mA figures should apply. No register of a real board was read to confirm it, and the figures with the bit set stay here as the worst case.
     - `approved()` in `agent/src/hardware_ring.rs` returns 26 for `Chip::Lp5036` and nothing for the IS31FL3246, and the tests in `agent/src/live_voice/ring.rs` and `agent/src/satellite/ul9.rs` hold both. There is no flag or environment override. A higher value, or any value for the IS31FL3246, needs its own approval.
6. Only then, with its own review and the Echo lock, a `Leds` that writes: one module at a time at the lowest level, to note the position and direction of `ledmod_0` to `_11` and to check the colours. The way back is the first state, then a reboot.
7. Confirm transfer errors reach the caller on each board. Compare the immediate readback with both the requested values and the actual light, including after a partial transfer and a retry.
8. The whole path with the hardware mute on: no OpenDot colour may appear, and the mute light must look the same with and without the agent.
