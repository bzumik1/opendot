# OpenDot

[![CI](https://github.com/bzumik1/opendot/actions/workflows/ci.yml/badge.svg)](https://github.com/bzumik1/opendot/actions/workflows/ci.yml)

OpenDot is an experimental Linux system for the Amazon Echo Dot 5th generation. The goal is a voice satellite for [Home Assistant](https://www.home-assistant.io/) that needs no cloud, returns to a working system when an update fails, and records nothing while it is muted.

> **Do not install this.** There is no release and no supported installation. The development unit has no USB recovery path any more, and none of the [21 release requirements](docs/release-readiness.md) is complete. A mistake can make an Echo unusable for good. Read [project status and recovery limits](docs/recovery-limits.md) first. What is ready for a bench session with USB, and what is not, is on [one page](docs/pre-sealing-readiness.md).

You can build everything and run most tests on a PC without an Echo.

## How it works

| Part | What it does | Where |
|---|---|---|
| Boot loader | U-Boot v2026.10. Picks a slot, checks the boot image, starts the watchdog, falls back when a trial fails | [bootloader/u-boot/](bootloader/u-boot), [docs](docs/mainline-uboot.md) |
| Kernel | Linux 6.12 with [echo64](https://github.com/b0bs0n/echo64)'s drivers and OpenDot's patches | [buildroot/](buildroot), [docs](docs/upstream.md) |
| Stage 1 | A small initramfs in the kernel. Starts only the system image that belongs to this kernel | [stage1/](buildroot/board/cannoli/stage1), [docs](docs/buildroot.md) |
| System | Buildroot 2026.02, a read-only SquashFS with Wi-Fi, SSH and a supervisor | [buildroot/](buildroot), [docs](docs/buildroot.md) |
| Agent | One Rust program that speaks the ESPHome native API, so Home Assistant finds the Echo as an ESPHome device | [agent/](agent), [docs](docs/home-assistant.md) |
| Updates | Two slots, a small record of which one to start, and signed approvals from Home Assistant | [bootctl/](bootctl), [ota/](ota), [docs](docs/ota-home-assistant.md) |

The hardware is the Echo Dot 5th generation, codename `cannoli`: MediaTek MT8519 with four Cortex-A55 cores, 512 MiB of memory and 512 MiB of SPI NAND. Boards with a TLV320ADC5140 microphone converter and a MAX98396 amplifier are the only ones OpenDot has run on.

### Two slots

The design: an update goes into the slot that is not running and gets one trial start. It becomes the default only after it is confirmed. A failed signature or hash, a kernel that hangs, a supervisor that stops or a missing confirmation leads back to the other slot without anybody touching the device. The table below says which of these an Echo has shown. The default image cannot update itself: it contains no update program. Its kernel can write only the slot that is not running, the slot record and, when the image is built for it, `userdata`; a [guard in the kernel](docs/buildroot.md#writes-to-nand) refuses everything else. `OPENDOT_OTA=1` adds the [update programs](docs/ota-device.md).

### Mute

The microphones count as muted until there is evidence that they are not. The gate in [tools/micprobe](tools/micprobe) opens only after 250 ms of readings that say unmuted, from the switch events and, on hardware, also from the chip behind the button. A press, a lost event, a read error, an old reading or a gap in the audio closes it and throws away what was waiting to be sent. On real hardware the gate does not open at all today, because the evidence for the switch is incomplete ([microphones](docs/mic.md), [voice input](docs/voice-input.md)).

## Status

As of 23 December 2026. **Bench** means seen on a real Echo with a development build, often once and with an older version. **Lab** means tested on a PC, with an emulator, simulated hardware or generated audio. A lab result does not show that an Echo does it.

| Area | Bench | Lab | Open |
|---|---|---|---|
| Boot | Linux 6.12.120 from NAND in both slots with OpenDot's U-Boot, five cold boots in a row | | 20 cold boots, 200 power cuts |
| Fallback | Bad hash; unconfirmed trial 3 of 3; hanging kernel 3 of 3; stopped supervisor | Damaged records, stale trials | The current image and signed slots |
| Signed boot | | RSA-4096 signatures and all refusals in U-Boot's sandbox | A production key; no Echo has run a signed image |
| Updates | | 50 updates and 25 rollbacks with Home Assistant on simulated flash; the [installer for the Echo](docs/ota-device.md), the write guard and [U-Boot updates](docs/uboot-wifi-ota.md) in QEMU | No update has run on an Echo. The [hardware checks](docs/pre-sealing-readiness.md) need a unit with USB |
| Wi-Fi and SSH | Connects; key-only SSH | Recovery after a lost router | The network did not come back by itself in the one long loss tested |
| Home Assistant | An older agent, run from memory: uptime, temperature, light level | Encrypted API, sensors, reconnects, long runs | The agent as a service in an installed image |
| Buttons | Single taps of Volume, Action and Mute | Long press, lost events | |
| Microphones | A few captures of about a second; silent while muted, once | Gate, resampling, voice sessions | Speech, delay and polarity of Mute; the hardware path refuses to start |
| Wake word | Three recorded phrases, given to the Echo as data | Detection in recorded and generated speech | Any use with a real microphone |
| Speaker | Amplifier detected | Announcements, answers and [media](docs/media-player.md) without sound; the [limiter chain](docs/rust-speaker-dsp.md) on test signals | Any sound. Nothing plays by default, and a build that can play [waits for a decision](docs/audio.md#decision-for-jakub) |
| LED ring | Controller detected | States and animations | Any light. The ceiling for the LP5036 (26 of 255) is approved but calculated, not measured; the IS31FL3246 stays dark |
| Timers and alarms | | [Local timers](docs/timers-alarms.md) with ring and sounds, and [alarms](docs/timers-alarms.md#alarms) set by Home Assistant, both optional. [Local "Stop"](docs/local-stop.md) with recorded speech; the open model misses its targets, so it stays off | Everything on hardware |
| Other sensors | Light level, temperature of the chip | [Presence, tap, power and thermal diagnostics](docs/sensors-ha-entities.md), all optional | Room temperature and movement need a bench check of their kernel patches, which are not in the image |
| Wi-Fi setup over Bluetooth | | [Improv](docs/improv-ble.md), optional; one unexplained missing notification | Everything on hardware |

The evidence for each line is in the [release checklist](docs/release-readiness.md) and the [boot history](docs/mainline-uboot.md). Open work is in [issue #21](https://github.com/bzumik1/opendot/issues/21).

## Post-v1.0 roadmap

Ideas for after version 1.0. No work on them has started, and none of them is a promise.

**Larger projects**

- **Neural accelerator.** An open driver for the two accelerator cores of the MT8519 (AZ2 Neural Edge, `IP0` and `IP1`). The [research](docs/az2-neural-edge-nna.md) shows that they can probably be powered, but their instruction format is published nowhere.
- **Wi-Fi extender.** An optional OpenWrt image that turns the Echo into a repeater, off by default: first a WDS bridge (option A), then an 802.11s mesh (option B).

**Features, in the suggested order**

1. **Bluetooth proxy for Home Assistant** over the ESPHome native API, at first only passive reception of Bluetooth Low Energy.
2. **Bluetooth speaker** as an A2DP sink, behind the same limiter as every other sound.
3. **Motion from Wi-Fi signals** (CSI). Kernel patch `0021` of echo64 and a policy for the `7663mp` firmware come first; then a comparison or a fusion with the [ultrasonic presence study](docs/ultrasound-presence.md).
4. **Direction of the speaker on the LED ring.** It needs a map from the three microphone holes to the ALSA channels.
5. **Intercom between Echos**, encrypted, with echo cancellation at both ends. Mute always wins, and a clear light or sound tells everyone in the room that a call is open.
6. **Local detection of sound events**, only with models and data under permissive licences, perhaps on the neural accelerator. **It would never be a smoke, fire or burglar alarm.**

## Try it on a PC

You need Linux and Rust 1.100.0 from [rustup](https://rustup.rs/), the version that CI and the image use.

```sh
cargo test --locked --workspace
cargo run --locked -p opendot-agent -- status
```

`status` prints one JSON object with the version, uptime and memory. It opens no network connection and needs no rights.

To run the agent as an ESPHome device on loopback, give it a made-up, locally administered MAC address. Stop it with Ctrl-C.

```sh
TEST_MAC=02:00:00:00:00:01
cargo run --locked -p opendot-agent -- serve --mac "$TEST_MAC"
```

Without a key it listens only on loopback. With `--encryption-key-file` it uses ESPHome's Noise encryption and may listen on the network ([Home Assistant](docs/home-assistant.md)).

Static programs for the Echo, 64-bit for OpenDot and 32-bit for TECHO5:

```sh
rustup target add aarch64-unknown-linux-musl armv7-unknown-linux-musleabihf
cargo build --locked --release --target aarch64-unknown-linux-musl
cargo build --locked --release --target armv7-unknown-linux-musleabihf
```

The complete image needs Docker and no signing key. After the downloads a build took 9 to 12 minutes with ten processor cores:

```sh
tools/build-image.sh
```

The result is in `out/build/images/`. What the files are is in [the Buildroot guide](docs/buildroot.md). Building an image is safe; there is no supported way to put it on an Echo.

`bootctl-ubi`, `security-fuzz`, `tools/micprobe`, `tools/acoustic-emi-diag`, `tools/opendot-ctl`, `tools/opendot-flasher` and `tools/player-loop` are separate crates outside the workspace. Run Cargo in their directories.

### Optional features

The default agent has no voice, sound or lights. Cargo features and build options add them for tests:

| Option | Adds | Guide |
|---|---|---|
| `--voice synthetic` | An Assist satellite that sends generated audio | [voice satellite](docs/voice-satellite.md) |
| `simulated-voice-input` | The microphone path and wake word with generated frames | [voice input](docs/voice-input.md), [wake word](docs/wake-word.md) |
| `simulated-peripherals` | Simulated buttons, Mute, ring and volume | [peripherals](docs/voice-peripherals.md) |
| `announce`, `announce-https` | Announcements, and music from Home Assistant or Music Assistant, to an output without sound | [announcements](docs/announcements.md), [media player](docs/media-player.md) |
| `weekly-lab` | Weekly flash reads in an emulated guest | [weekly reads](docs/weekly-boot-reads.md) |
| `OPENDOT_UL9_BUTTON=1`, `OPENDOT_UL9_RING=1` | A second agent for the real microphone in the image, never started by itself and stopped by the Mute gate | [voice input](docs/voice-input.md#dedicated-ul9-agent) |
| `OPENDOT_SATELLITE=1` | The voice satellite as a service that starts at boot. Its microphone stays closed until the Mute evidence is supplied | [satellite](docs/satellite.md) |
| `OPENDOT_OTA=1` | The programs that install a signed update from Home Assistant | [updates on an Echo](docs/ota-device.md) |
| `OPENDOT_UBOOT_UPDATES=1` | U-Boot updates over Wi-Fi, not yet run on an Echo | [U-Boot updates](docs/uboot-wifi-ota.md) |
| `OPENDOT_WRITABLE_DATA=1` | Settings that stay in `userdata`, not yet run on an Echo | [writable data](docs/writable-userdata.md) |
| `OPENDOT_AGENT_HTTPS=1` | Announcements over HTTPS | [HTTPS profile](docs/agent-image-https.md) |
| `OPENDOT_BOOT_OBSERVER=1` | A read-only program that reports the slot record | [boot observer](docs/bootctl.md#optional-read-only-cannoli-observer) |
| `OPENDOT_IMPROV=1` | Wi-Fi setup over Bluetooth | [Improv](docs/improv-ble.md) |

The `OPENDOT_…` options are variables for `tools/build-image.sh`; all of them are off by default. [Buildroot](docs/buildroot.md) says which ones exclude each other.

## Guides

- [Getting started](docs/getting-started.md): what you need, the USB session, Wi-Fi, Home Assistant and the way back
- [Troubleshooting](docs/troubleshooting.md): from the symptom to the fix
- [Architecture](docs/architecture.md): boot, updates, sound and Home Assistant in diagrams
- [Hardware variants](docs/hardware-variants.md): which chips exist and what is tested
- [opendot-ctl](docs/opendot-ctl.md): the helper for your computer

These guides are a preview. There is no supported installation yet.

## Repository

| Path | Content |
|---|---|
| [agent/](agent) | The agent |
| [voice-input/](voice-input), [wake-word/](wake-word), [mic-ipc/](mic-ipc), [tools/micprobe/](tools/micprobe) | Microphone pipeline, wake word, link to an optional echo canceller, Mute gate |
| [speaker-dsp/](speaker-dsp) | Limiter and filters in front of the speaker |
| [peripherals/](peripherals), [ultrasound-presence/](ultrasound-presence) | LED ring, buttons, light sensor, temperature; optional presence sensing |
| [improv-ble/](improv-ble), [datastore/](datastore) | Optional Wi-Fi setup over Bluetooth, small files that survive a power cut |
| [bootctl/](bootctl), [bootctl-ubi/](bootctl-ubi) | Slot record, its NAND storage and the lab for it |
| [ota/](ota), [ota-sim/](ota-sim) | Update controller and a simulated device |
| [custom_components/](custom_components) | Home Assistant integrations for updates and the boot sensor |
| [bootloader/u-boot/](bootloader/u-boot) | U-Boot board code, patches and tests |
| [buildroot/](buildroot) | Image, kernel patches, device tree, stage 1 |
| [security-fuzz/](security-fuzz) | Fuzzing of every parser of untrusted input |
| [web-flasher/](web-flasher), [tools/opendot-flasher/](tools/opendot-flasher), [tools/usb-flasher/](tools/usb-flasher) | Guided host side for the USB session, tested only against a simulator, and the flasher that starts from RAM |
| [tools/](tools) | Builds, signing, tests and labs |
| [docs/](docs) | Everything that code comments would say; the code has none |

Good places to start in the documentation:

- **Safety:** [recovery limits](docs/recovery-limits.md), [audit of updates and NAND writes](docs/ota-safety-audit.md), [readiness before sealing](docs/pre-sealing-readiness.md), [release checklist](docs/release-readiness.md), [security policy](SECURITY.md), [fuzzing](docs/security-fuzzing.md)
- **Boot and updates:** [U-Boot](docs/mainline-uboot.md), [signatures](docs/fit-signatures.md), [key policy](docs/fit-key-lifecycle.md), [slot record](docs/bootctl.md), [updates from Home Assistant](docs/ota-home-assistant.md), [repeated updates](docs/ota-rounds.md), [NAND tests](docs/ubi-current-results.md), [updates on an Echo](docs/ota-device.md), its [lab](docs/ota-device-lab.md), [keys](docs/ota-keys.md) and [controller](docs/ota-controller-placement.md), [quality of the Home Assistant integrations](docs/ha-integrations-quality.md), [slot writes](docs/ota-ebch-hardening.md), [U-Boot updates](docs/uboot-wifi-ota.md), [safety audit](docs/ota-safety-audit.md), [watchdog](docs/watchdog-restart.md), [Wi-Fi recovery](docs/wifi-recovery.md), [the one USB session](docs/non-usb-update-plan.md) and its [flasher kit](docs/usb-flasher-kit.md), [web flasher and local companion](docs/web-flasher.md)
- **Image:** [Buildroot](docs/buildroot.md), [writable data](docs/writable-userdata.md), [integration record](docs/cannoli-integration-20261219.md), [HTTPS profile](docs/agent-image-https.md), [notices](docs/agent-notices.md)
- **Voice and sound:** [satellite](docs/satellite.md), [microphones](docs/mic.md), [Mute evidence](docs/mute-evidence.md), [voice input](docs/voice-input.md), [wake word training](docs/wake-word-training.md), [media player](docs/media-player.md), [timers and alarms](docs/timers-alarms.md), [local "Stop"](docs/local-stop.md), [comparison with a stock Echo](docs/stop-comparison.md), [audio output](docs/audio.md), [first speaker test](docs/speaker-first-test.md), [virtual player](docs/player-loop.md), [LED ring and sensors](docs/peripherals.md), [room temperature and tap in Home Assistant](docs/sensors-ha-entities.md), [power, thermal and noise diagnostics](docs/power-thermal-diagnostics.md), [presence from ultrasound](docs/ultrasound-presence.md), [speaker limiter](docs/rust-speaker-dsp.md), [echo canceller link](docs/mic-ipc.md)
- **Hardware research:** [neural accelerator](docs/az2-neural-edge-nna.md), [room temperature](docs/room-temperature.md), [accelerometer](docs/accelerometer.md), [device tree review](docs/kernel-dts-upstream-review.md)
- **Project:** [contributing](CONTRIBUTING.md), [licensing](docs/licensing.md), [upstream register](docs/upstream.md), [repository checks](docs/repo-checks.md), [audit of December 2026](docs/opensource-audit.md)

## Licence

OpenDot's own code is under the [MIT licence](LICENSE-MIT) or the [Apache License 2.0](LICENSE-APACHE), at your choice. Some parts differ: `bootctl`, `bootctl-ubi`, `ota` and `ota-sim` are GPL-2.0-or-later, `wake-word` is `Apache-2.0 AND BSD-3-Clause`, the kernel, U-Boot and echo64 parts are under the GPL, and files with an SPDX line follow that line. [REUSE.toml](REUSE.toml) names the licence of every file and [licensing](docs/licensing.md) explains it.

**Wake word models.** The repository contains no model; a build with `OPENDOT_SATELLITE=1` downloads one. The stock wake word models are Apache-2.0, © Open Home Foundation. The training data their publisher documents includes [WHAM!](https://wham.whisper.ai/), which is licensed CC BY-NC 4.0 (non-commercial). Whether that term reaches the weights is not settled law, and OpenDot takes no position on it. `OPENDOT_WAKE_WORD=local` builds an image with a model you trained yourself, only from CC0, CC BY 4.0, MIT and Apache-2.0 data; the shipped recipe does not reach its own limits yet ([docs/wake-word-training.md](docs/wake-word-training.md)). Read [the wake word guide](docs/wake-word.md) before you use an image with a model commercially.

OpenDot is not connected with Amazon, MediaTek, Home Assistant or ESPHome. Their names belong to them. The repository contains none of Amazon's software.

## Credits

- [echo64](https://github.com/b0bs0n/echo64): the Linux port for this hardware, with its drivers, device tree and flash layout
- [TECHO5 Dot](https://github.com/HuskerMinion/techo5-dot): a working voice satellite for the same Echo, and much of what is known about its hardware
- [WallView](https://github.com/bzumik1/wallview): the system and update design
- [U-Boot](https://www.u-boot.org/), [Buildroot](https://buildroot.org/), [ESPHome](https://esphome.io/), the [microWakeWord models](https://github.com/esphome/micro-wake-word-models) and [TensorFlow](https://www.tensorflow.org/)
