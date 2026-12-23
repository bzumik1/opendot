# OpenDot

[![CI](https://github.com/bzumik1/opendot/actions/workflows/ci.yml/badge.svg)](https://github.com/bzumik1/opendot/actions/workflows/ci.yml)

OpenDot is an experimental Linux project for the Amazon Echo Dot 5th generation
(`cannoli`). The goal is a local Home Assistant voice satellite with a Rust
agent and recoverable system updates.

## Current status

**No supported installation is available.**
Start with [project status and recovery limits](docs/recovery-limits.md) and the
[release evidence checklist](docs/release-readiness.md).
The bench unit booted both development slots during earlier USB tests.
USB is now disconnected and the bench has no USB recovery path. The owner no longer has `echo1`.
The signed chain on hardware and a return to TECHO5 remain unproven.

## Agent and image service

`opendot-agent status` is read-only. It prints a single JSON
object with the agent version, OS, target architecture, uptime in seconds and
total and available memory in KiB. Missing Linux procfs metrics appear as
`null`. It opens no network sockets and needs no credentials or root access.

`opendot-agent serve` speaks the ESPHome native API with a device identity
and an uptime sensor. It listens on loopback by default and in plaintext only
there; with `--encryption-key-file` it uses ESPHome's Noise encryption and may
listen on the LAN ([docs/home-assistant.md](docs/home-assistant.md)). In the image,
`S60opendot-agent` keeps it running: on loopback without a key, and on the LAN
with Noise and mDNS discovery once a per-device key has been provisioned into
`userdata`. Wi-Fi setup from Home Assistant over Bluetooth (Improv) exists only
as an optional lab service that the default image omits. In one run of its
virtual-controller (VHCI) test, the final notification was missing although both
sends had succeeded, and the cause is undetermined
([docs/improv-ble.md](docs/improv-ble.md)).

`opendot-agent check` tests the running image service over encrypted loopback.
It requires the device key and the expected device identity. A successful
probe shows that the local API answers. Home Assistant reachability requires
a separate check.

`--voice synthetic` adds an opt-in Assist satellite that streams generated test
audio and opens no microphone or speaker
([docs/voice-satellite.md](docs/voice-satellite.md)). A build feature that is off
by default feeds it from the microphone pipeline with simulated frames
([docs/voice-input.md](docs/voice-input.md)) and can start a run when it hears
a wake word in them ([docs/wake-word.md](docs/wake-word.md)). Another adds
simulated buttons, mute switch, LED ring and output volume
([docs/voice-peripherals.md](docs/voice-peripherals.md)). A third plays Home
Assistant's announcements to a software output that makes no sound
([docs/announcements.md](docs/announcements.md)). The image service enables none of
these options or the optional sensor export. Its keyed listener uses Noise
on all IPv4 interfaces on port 6053. Tests with containerized Home Assistant
Core and the [virtual player](docs/player-loop.md) do not establish live
microphone or speaker operation on an Echo.

A separate opt-in UL9 build (`OPENDOT_UL9_RING=1`) packages `opendot-agent-ul9`
with no autostart, wake model or keys. Its microphone input refuses to start
without verified mute evidence, and ring writes need an approved LED current
limit that does not exist yet ([docs/voice-input.md](docs/voice-input.md#dedicated-ul9-agent)).

A second opt-in, `OPENDOT_UL9_BUTTON=1`, packages the same `opendot-agent-ul9` path
with the Action button worker only. It has no Improv writer, no Bluetooth
provisioning and no ring worker, so a long Action press is cancelled. It conflicts
with the ring option, adds no autostart, wake model or keys and stops at the same
mute evidence gate ([docs/voice-input.md](docs/voice-input.md#optional-action-and-improv-worker)).

`OPENDOT_SATELLITE=1` builds a permanent Home Assistant voice satellite service. Its microphone stays closed until the mute evidence is supplied ([docs/satellite.md](docs/satellite.md)).

The default [Buildroot image](docs/buildroot.md) mounts its file systems
read-only, lets the kernel write only the inactive slot and the A/B record
([write guard](docs/buildroot.md#writes-to-nand)) and has no updater
unless it is built with `OPENDOT_OTA=1`, which is
[tested only in QEMU](docs/ota-device.md). An opt-in
build can save settings in [`userdata`](docs/writable-userdata.md). The default
image also runs no weekly maintenance service. The `weekly-lab` agent feature is
for a synthetic NAND guest, and the default builds omit it
([docs/weekly-boot-reads.md](docs/weekly-boot-reads.md)). See the [integration
record](docs/cannoli-integration-20261219.md) for the offline build and
[optional HTTPS profile](docs/agent-image-https.md).

The default `opendot-peripherals` tool reads the LED ring, buttons, light sensor
and CPU temperature and simulates the ring states. It writes nothing to the
hardware. The optional `ring-write` library feature adds a sysfs ring writer.
The UL9 ring build enables it and so do the ring tests. No LED current ceiling
has been approved ([docs/peripherals.md](docs/peripherals.md)).

## Development

Use a current stable Rust toolchain with rustup. For the optional loopback
server, set `TEST_MAC` to a unique, locally administered test MAC address.
Stop the foreground server with Ctrl-C.

```sh
cargo test --locked
cargo run --locked -p opendot-agent -- status
cargo run --locked -p opendot-agent -- serve --mac "$TEST_MAC"
```

Build static Linux executables for the current 32-bit TECHO5 environment
and the 64-bit development image.

```sh
rustup target add armv7-unknown-linux-musleabihf aarch64-unknown-linux-musl
cargo build --locked --release --target armv7-unknown-linux-musleabihf
cargo build --locked --release --target aarch64-unknown-linux-musl
```

Each binary is written to `target/<target>/release/opendot-agent`.
CI runs `status` and `serve` from both executables under QEMU, with `serve`
checked against `aioesphomeapi`. This exercises the CLI and API with Linux
procfs, without emulating the Echo board or peripherals. The lab features
are off by default, and `bootctl-ubi` and `tools/micprobe` are separate crates
outside the workspace.

## Development evidence and open work

- [Wi-Fi recovery](docs/wifi-recovery.md) and [bench boot history](docs/mainline-uboot.md)
- [FIT signatures](docs/fit-signatures.md), [slot records](docs/bootctl.md) and [synthetic NAND tests](docs/ubi-current-results.md)
- [Read-only Home Assistant boot sensor in the lab](docs/bootctl.md#home-assistant-boot-sensor)
- [Home Assistant update simulation](docs/ota-home-assistant.md) and [repeated updates and rollback](docs/ota-rounds.md)
- [Updating U-Boot over Wi-Fi](docs/uboot-wifi-ota.md), off by default and not yet run on hardware
- [Updates on a real Echo](docs/ota-device.md), [slot writes that never rewrite the volume table](docs/ota-ebch-hardening.md), [keys](docs/ota-keys.md) and [where the controller runs](docs/ota-controller-placement.md), not yet run on hardware
- [Release evidence checklist](docs/release-readiness.md), [production checklist #21](https://github.com/bzumik1/opendot/issues/21) and [upstream work](docs/upstream.md)

OpenDot draws on [TECHO5 Dot](https://github.com/HuskerMinion/techo5-dot)
for hardware and voice work, [echo64](https://github.com/b0bs0n/echo64)
for Linux support and [WallView](https://github.com/bzumik1/wallview)
for system and update design.

Keep device backups, logs, network configuration and keys outside this repository.
