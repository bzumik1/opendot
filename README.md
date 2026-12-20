# OpenDot

[![CI](https://github.com/bzumik1/opendot/actions/workflows/ci.yml/badge.svg)](https://github.com/bzumik1/opendot/actions/workflows/ci.yml)

OpenDot is an experimental Linux project for the Amazon Echo Dot 5th generation
(`cannoli`). The goal is a local Home Assistant voice satellite with a Rust
agent and recoverable system updates.

## Current status

**No supported installation is available.** Start with [project status and recovery limits](docs/recovery-limits.md).
The bench unit booted both development slots during earlier USB tests.
USB is now disconnected. The bench and `echo1` both lack cable recovery.
The signed chain and a return to TECHO5 on `echo1` remain unproven.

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
`userdata`. Wi-Fi setup from Home Assistant over Bluetooth (Improv) is only a
design so far ([docs/improv-ble.md](docs/improv-ble.md)).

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

The [Buildroot image](docs/buildroot.md) uses read-only flash partitions.
See the [integration record](docs/cannoli-integration-20261219.md) for the
offline build and [optional HTTPS profile](docs/agent-image-https.md).

`opendot-peripherals` reads the LED ring, buttons, light sensor and CPU
temperature and simulates the ring states. It writes nothing to the hardware
([docs/peripherals.md](docs/peripherals.md)).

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
CI runs both executables under QEMU. This exercises the CLI with Linux
procfs, without emulating the Echo board or peripherals.

## Development evidence and open work

- [Wi-Fi recovery](docs/wifi-recovery.md) and [bench boot history](docs/mainline-uboot.md)
- [FIT signatures](docs/fit-signatures.md), [slot records](docs/bootctl.md) and [synthetic NAND tests](docs/ubi-current-results.md)
- [Read-only Home Assistant boot sensor in the lab](docs/bootctl.md#home-assistant-boot-sensor)
- [Home Assistant update simulation](docs/ota-home-assistant.md) and [repeated updates and rollback](docs/ota-rounds.md)
- [Production checklist](https://github.com/bzumik1/opendot/issues/21) and [upstream work](docs/upstream.md)

OpenDot draws on [TECHO5 Dot](https://github.com/HuskerMinion/techo5-dot)
for hardware and voice work, [echo64](https://github.com/b0bs0n/echo64)
for Linux support and [WallView](https://github.com/bzumik1/wallview)
for system and update design.

Keep device backups, logs, network configuration and keys outside this repository.
