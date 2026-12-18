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

Limits against misbehaving clients: at most 4 connections at once, frames up to 16 KiB, 10 s to send the hello, any other message before the hello or a non-plaintext preamble closes the connection, and 10 s for each write.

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

`cargo test` covers the wire format (varints, framing, partial and oversized frames, field encoding) and runs full sessions against a server on `127.0.0.1:0`: hello, device info, entities, two state pushes, ping, disconnect, two reconnects, and that a message before the hello, a non-plaintext preamble, a silent client and a client that stops answering pings are all disconnected.

`tools/ha-api-check.py BINARY [--expect-uptime]` drives the binary with [aioesphomeapi](https://github.com/esphome/aioesphomeapi), the client library of Home Assistant's ESPHome integration, on loopback: `status` still works, a non-loopback `--listen` is refused, two full sessions (device info, entity list, subscribed state) and `ReconnectLogic` reconnecting after the agent is killed and restarted. CI runs it on Linux with `--expect-uptime`.

Results on 2026-12-18, aioesphomeapi 46.35.1 (it sends API 1.21; the agent answers 1.12):

| Where | Binary | Result |
|---|---|---|
| macOS, arm64 | debug build | PASS (no `/proc`, uptime sent as missing) |
| Docker `python:3.13-slim`, Linux arm64 | release `aarch64-unknown-linux-musl` | PASS, uptime from `/proc/uptime` |
| Docker `alpine:3.21`, Linux arm64 | release `aarch64-unknown-linux-musl` | identity from `--interface eth0`; `serve` without `wlan0` exits 1; `[::1]` accepted |

Both release targets build (`armv7-unknown-linux-musleabihf` about 370 KiB, `aarch64-unknown-linux-musl` about 390 KiB, static and stripped); the armv7 binary runs only in CI under QEMU, since the Mac's Docker has no 32-bit ARM.

Not tested yet: a real Home Assistant (needs Noise or a tunnel, and a change in Jakub's Home Assistant), and an Echo.
