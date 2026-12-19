# OpenDot

[![CI](https://github.com/bzumik1/opendot/actions/workflows/ci.yml/badge.svg)](https://github.com/bzumik1/opendot/actions/workflows/ci.yml)

OpenDot is an experimental Linux project for the Amazon Echo Dot 5th generation
(`cannoli`). The goal is a local Home Assistant voice satellite with a Rust
agent and recoverable system updates.

## Current status

The first component is a read-only diagnostic CLI. It prints a single JSON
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

`--voice synthetic` adds an opt-in Assist satellite that streams generated test
audio and opens no microphone or speaker
([docs/voice-satellite.md](docs/voice-satellite.md)). A build feature that is off
by default feeds it from the microphone pipeline with simulated frames
([docs/voice-input.md](docs/voice-input.md)) and can start a run when it hears
a wake word in them ([docs/wake-word.md](docs/wake-word.md)). Another adds
simulated buttons, mute switch, LED ring and output volume
([docs/voice-peripherals.md](docs/voice-peripherals.md)). A third plays Home
Assistant's announcements to a software output that makes no sound
([docs/announcements.md](docs/announcements.md)). The service never turns any of
them on.

A Buildroot image for the Echo Dot 5 builds from `buildroot/` ([docs/buildroot.md](docs/buildroot.md)); it has not run on an Echo yet.

`opendot-peripherals` reads the LED ring, buttons, light sensor and CPU
temperature and simulates the ring states. It writes nothing to the hardware
([docs/peripherals.md](docs/peripherals.md)).

## Development

Use a current stable Rust toolchain with rustup.

```sh
cargo test --locked
cargo run --locked -- status
cargo run --locked -- serve --mac 02:00:00:00:00:01
```

Build static Linux executables for the current 32-bit TECHO5 environment
and the planned 64-bit port.

```sh
rustup target add armv7-unknown-linux-musleabihf aarch64-unknown-linux-musl
cargo build --locked --release --target armv7-unknown-linux-musleabihf
cargo build --locked --release --target aarch64-unknown-linux-musl
```

Each binary is written to `target/<target>/release/opendot-agent`.
CI runs both executables under QEMU. This exercises the CLI with Linux
procfs, without emulating the Echo board or peripherals.

## Roadmap

1. Measure idle resources on a working [TECHO5 Dot](https://github.com/HuskerMinion/techo5-dot) alongside its voice service.
2. Expose diagnostics to Home Assistant and test reconnection on a local network.
3. Evaluate the ARM64 drivers from [echo64](https://github.com/b0bs0n/echo64) on a separate development unit.
4. Prototype a Buildroot image and signed A/B updates inspired by [WallView](https://github.com/bzumik1/wallview). Verify rollback and recovery before daily use. Starting an update or a rollback from Home Assistant works with simulated devices only ([docs/ota-home-assistant.md](docs/ota-home-assistant.md)).
5. Port mainline U-Boot with read-only NAND and A/B rollback, first on a development unit with USB ([design](docs/mainline-uboot.md)).

Keep device backups, logs, network configuration and keys outside this repository.
