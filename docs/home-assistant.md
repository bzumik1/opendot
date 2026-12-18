# Home Assistant: the ESPHome native API

`opendot-agent serve` speaks the [ESPHome native API](https://esphome.io/components/api/) as a device, the way an ESPHome node does, so Home Assistant's ESPHome integration can adopt an Echo without a custom integration. This is the first slice from the roadmap (#21, "Rust agent speaks the ESPHome native API to Home Assistant"): identity, one diagnostic sensor and reconnection. Voice, media, LEDs and buttons come later.

```sh
opendot-agent serve [--listen ADDR] [--name NAME] [--interface IFACE | --mac MAC]
```

| Option | Default | Meaning |
|---|---|---|
| `--listen` | `127.0.0.1:6053` | TCP address; only loopback addresses are accepted (below) |
| `--interface` | `wlan0` | network interface whose factory MAC address (`/sys/class/net/IFACE/address`) is the device identity |
| `--mac` | none | MAC address to use instead of reading an interface (tests) |
| `--name` | `opendot-` + last three MAC bytes | ESPHome node name: 1–31 lowercase letters, digits and inner hyphens |

The agent logs one line per connection event to stderr and runs until it is killed. `opendot-agent status` is unchanged and still opens no sockets. Nothing starts `serve` in the image yet.

## Security

The API runs in plaintext for now: no Noise encryption, no password. Anyone who can reach the port could read the device and, once there are controls, drive it. So `serve` refuses every non-loopback address (`0.0.0.0`, `::`, a LAN address) and exits with status 1; the default binds `127.0.0.1`. Exposing the API on the LAN, and with it adoption by Home Assistant on another host, waits for Noise (`Noise_NNpsk0_25519_ChaChaPoly_SHA256`, a per-device key kept off the repository) in a later PR. Until then a test from another host goes through an SSH tunnel (`ssh -L 6053:127.0.0.1:6053`), which encrypts the hop.

Limits against misbehaving clients:
- at most 4 connections at once; a slot is taken before the connection's thread starts and released when the slot guard drops, on every path: a normal close, an error, and a failed `thread::Builder::spawn` (the guard moves into the closure, which is dropped with the error); a panic aborts the whole process in release builds (`panic = "abort"`), so it frees every slot with it;
- a complete, valid `HelloRequest` within 10 s of `accept`, an absolute deadline: bytes of an unfinished frame do not extend it;
- frames up to 16 KiB; any other message before the hello, or a non-plaintext preamble, closes the connection;
- 10 s for each write.

## What Home Assistant sees

| Message | Answer |
|---|---|
| `HelloRequest` | API 1.12, server info `opendot-agent <version>`, node name |
| `AuthenticationRequest` | ignored, as current ESPHome firmware does; `uses_password` is false |
| `DeviceInfoRequest` | name and friendly name, MAC address (upper case, `AA:BB:…`), manufacturer `OpenDot`, model `Echo Dot (5th Gen)`, project `opendot.agent` at the agent version; `esphome_version` is empty because this is not ESPHome firmware; `api_encryption_supported` false |
| `ListEntitiesRequest` | one sensor, then `ListEntitiesDoneResponse` |
| `SubscribeStatesRequest` | the sensor state at once, then every 60 s |
| `PingRequest` | `PingResponse` |
| `DisconnectRequest` | `DisconnectResponse`, then close |
| anything else | ignored |

The sensor is **Uptime**: object id `uptime`, key `fnv1("uptime")` as ESPHome computes entity keys, unit `s`, device class `duration`, state class `total_increasing`, entity category diagnostic. Its value is the whole seconds of `/proc/uptime`; when that cannot be read the state is sent with `missing_state`, never as 0.

Home Assistant keys a config entry on the MAC address, so the identity comes from the factory Wi-Fi address that `wlan0` carries (PR #20), and stays the same across restarts and updates. If the interface or its address is missing, `serve` exits instead of inventing one.

## Reconnection

The agent is the server; Home Assistant reconnects. On the agent's side:
- after a disconnect, a closed socket or a timeout it keeps listening, and every new connection starts a fresh session;
- after 30 s without a byte from the client it sends a `PingRequest`, and after 90 s of silence it closes the connection, so a client that vanished with the network (no FIN, no RST) does not hold a slot;
- a restart of the agent drops the connection; aioesphomeapi's `ReconnectLogic`, which Home Assistant uses, reconnects with its backoff.

## Verification

What each layer covers, and what it does not:

| Layer | Runs | Covers |
|---|---|---|
| `cargo test` (CI `check`, host x86-64) | in-process server on `127.0.0.1:0`, raw TCP client | varints, framing, partial and oversized frames, field encoding, the entity key; a full session (hello, device info, entities, two state pushes, ping, disconnect) and two reconnects; disconnects for a message before the hello, a non-plaintext preamble, a silent client, a client that stops answering pings, and a client that drips an unfinished frame past the hello deadline; client slots released after use and after a failed thread spawn |
| `tools/ha-api-check.py`, CI `home-assistant-api` | host x86-64 debug build, aioesphomeapi 46.35.1 | `status` still works; a non-loopback `--listen` is refused; two full sessions (device info, entity list, subscribed state with real uptime); `ReconnectLogic` reconnecting after the agent is killed and restarted |
| the same script, CI `linux` matrix | release `armv7-unknown-linux-musleabihf` and `aarch64-unknown-linux-musl` under `qemu-arm` / `qemu-aarch64` user mode (`--runner`) | the same checks on the binaries the image ships, ARM code generation included |

QEMU user mode runs the ARM binary on the runner's kernel: `/proc/uptime` and sockets are the runner's, and neither the Echo board, its kernel nor `/sys/class/net/wlan0` are emulated, so the identity is always given with `--mac`. Reading the MAC from an interface was checked by hand in Docker (`--interface eth0`, and `serve` exiting 1 when `wlan0` is missing).

Results on 2026-12-18, aioesphomeapi 46.35.1 (it sends API 1.21; the agent answers 1.12):

| Where | Binary | Result |
|---|---|---|
| macOS, arm64 | debug build | PASS (no `/proc`, uptime sent as missing) |
| Docker `python:3.13-slim`, Linux arm64 | release `aarch64-unknown-linux-musl`, native | PASS, uptime from `/proc/uptime` |
| Docker `python:3.13-slim`, Linux arm64 | release `armv7-unknown-linux-musleabihf` under `qemu-arm` | PASS, uptime from `/proc/uptime` |
| Docker `alpine:3.21`, Linux arm64 | release `aarch64-unknown-linux-musl` | identity from `--interface eth0`; `serve` without `wlan0` exits 1; `[::1]` accepted |

Both release targets are static and stripped, at about 370 KiB (armv7) and 390 KiB (aarch64).

Not tested yet: a real Home Assistant (needs Noise or a tunnel, and a change in Jakub's Home Assistant), and an Echo.
