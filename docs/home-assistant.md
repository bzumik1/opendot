# Home Assistant: the ESPHome native API

`opendot-agent serve` speaks the [ESPHome native API](https://esphome.io/components/api/) as a device, the way an ESPHome node does, so Home Assistant's ESPHome integration can adopt an Echo without a custom integration. This is the first slice from the roadmap (#21, "Rust agent speaks the ESPHome native API to Home Assistant"): identity, one diagnostic sensor and reconnection. Voice, media, LEDs and buttons come later.

```sh
opendot-agent serve [--listen ADDR] [--name NAME] [--interface IFACE | --mac MAC] [--encryption-key-file PATH]
```

| Option | Default | Meaning |
|---|---|---|
| `--listen` | `127.0.0.1:6053` | TCP address; without `--encryption-key-file` only loopback addresses are accepted (below) |
| `--interface` | `wlan0` | network interface whose factory MAC address (`/sys/class/net/IFACE/address`) is the device identity |
| `--mac` | none | MAC address to use instead of reading an interface (tests) |
| `--name` | `opendot-` + last three MAC bytes | ESPHome node name: 1–31 lowercase letters, digits and inner hyphens |
| `--encryption-key-file` | none | file with this device's Noise key; turns on encryption for every connection ([Encryption](#encryption)) |

The agent logs one line per connection event to stderr and runs until it is killed. `opendot-agent status` is unchanged and still opens no sockets. Nothing starts `serve` in the image yet.

## Security

Without `--encryption-key-file` the API runs in plaintext with no password, as in the first slice. Anyone who can reach the port could read the device and, once there are controls, drive it, so `serve` then refuses every non-loopback address (`0.0.0.0`, `::`, a LAN address) and exits with status 1. The default is still `127.0.0.1:6053`, with or without a key. A test from another host without a key goes through an SSH tunnel (`ssh -L 6053:127.0.0.1:6053`).

With `--encryption-key-file` every connection is encrypted, and only then may `--listen` name a LAN or wildcard address. There is no way back to plaintext while the agent runs: the mode is chosen once at start, a plaintext client is rejected, and a key problem stops the agent at start instead of falling back.

Limits against misbehaving clients, the same in both modes:
- at most 4 connections at once; a slot is taken before the connection's thread starts and released when the slot guard drops, on every path: a normal close, an error, and a failed `thread::Builder::spawn` (the guard moves into the closure, which is dropped with the error); a panic aborts the whole process in release builds (`panic = "abort"`), so it frees every slot with it;
- a complete, valid `HelloRequest` within 10 s of `accept`, an absolute deadline: bytes of an unfinished frame do not extend it, and with encryption the whole Noise handshake has to fit in the same 10 s;
- frames up to 16 KiB of message; with encryption, handshake frames up to 128 bytes (ESPHome's own limit) and data frames up to 16 KiB plus the 4-byte header and the 16-byte tag; any other message before the hello, or a preamble of the other mode, closes the connection;
- 10 s for each write.

## Encryption

The agent speaks ESPHome's Noise transport, the one Home Assistant uses when an ESPHome device has an `api: encryption: key:`:
- `Noise_NNpsk0_25519_ChaChaPoly_SHA256`, the agent is the responder, prologue `NoiseAPIInit\0\0`, the 32-byte key as PSK 0;
- frames are `0x01`, a big-endian 16-bit length and the payload; the client's empty hello frame is answered with the server hello `0x01`, node name, `\0`, MAC as 12 lower-case hex digits, `\0`;
- the client's handshake frame is `0x00` and the Noise message; the agent answers `0x00` and its own message, or `0x01` and a reason, then closes: `Handshake MAC failure` for a wrong key (aioesphomeapi raises `InvalidEncryptionKeyAPIError`, Home Assistant asks for the key again), `Bad indicator byte` for a plaintext client (`RequiresEncryptionAPIError`), `Bad handshake packet len`, `Empty handshake message`, `Bad handshake error byte`, `Handshake error`;
- after the handshake each message is encrypted as message type (16 bits), length (16 bits) and the protobuf, big-endian; a frame that fails to decrypt, or whose length field does not match, closes the connection without an answer.

The Noise state machine, X25519, ChaCha20-Poly1305 and SHA-256 come from [`snow`](https://github.com/mcginty/snow) 0.10.3 with only those primitives enabled (no AES-GCM, BLAKE2 or other resolvers); the ephemeral key comes from the kernel through `getrandom`. `base64` decodes the key. The whole dependency tree is pure Rust (`libc` only for the `getrandom` system call), static with musl; licences are in `docs/upstream.md`. What "verified" means here:
- `snow` is the Noise library most Rust projects use, and WallView already runs it with Home Assistant; its README states it **has not had a formal audit**. Its primitives come from RustCrypto and dalek-cryptography; of them, `chacha20poly1305` names an NCC Group audit (of an earlier version) in its README;
- the RustSec advisories for `snow` (RUSTSEC-2024-0011, RUSTSEC-2026-0626), `curve25519-dalek` (RUSTSEC-2024-0344, RUSTSEC-2026-0620), `chacha20` and `sha2` all name older versions; the locked versions are patched (checked 2026-12-18). RUSTSEC-2026-0626 concerns reuse of a `HandshakeState` after an error, which the agent never does: any handshake error ends the connection;
- interoperability is tested against an independent implementation: aioesphomeapi uses the Python `noiseprotocol` package on top of `cryptography` (OpenSSL).

### The key file

```text
AA:BB:CC:DD:EE:FF <base64 of 32 random bytes>
```

One line: the MAC address of the device the key belongs to and the key in standard base64 (44 characters, the same string Home Assistant asks for). The agent refuses to start (exit 1) when the file is missing, is a symbolic link or not a regular file, can be read by group or others (`chmod 600`), is larger than 256 bytes, holds more than one line, names another device's MAC (the identity of `--interface` or `--mac`), or the key is not valid base64, not 32 bytes, or all zeros (the well-known key of ESPHome's provisioning). The messages name the path and the reason, never the key or the file's contents, and the key is not logged at any later point.

The key never goes into the repository, not even into the ignored `local/` directory. Generate it on a trusted machine, for example:

```sh
umask 077
printf '%s %s\n' "$MAC" "$(head -c 32 /dev/urandom | base64)" > opendot-api.key
```

and give the same base64 string to Home Assistant when it asks for the device's encryption key. Where the key lives on an Echo (it has to survive updates, so `userdata`, not the image) is decided together with the init service; nothing in the image starts `serve` or holds a key yet.

Not taken from WallView, which also speaks Noise (`agent/src/esphome/frame.rs` there): its plaintext adoption and the all-zero-key provisioning through `NoiseEncryptionSetKeyRequest`, which let anyone on the network who reaches a new device first set its key; the agent therefore answers `api_encryption_supported` false and ignores that request. Also different: the handshake has to finish within the absolute hello deadline, handshake frames are capped at 128 bytes instead of 64 KiB, and a data frame whose length field disagrees with its size is rejected instead of truncated.

The key stays in the process's memory for its lifetime and is not wiped on exit.

## What Home Assistant sees

| Message | Answer |
|---|---|
| `HelloRequest` | API 1.12, server info `opendot-agent <version>`, node name |
| `AuthenticationRequest` | ignored, as current ESPHome firmware does; `uses_password` is false |
| `NoiseEncryptionSetKeyRequest` | ignored; the key comes only from the key file |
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
- a restart of the agent drops the connection; aioesphomeapi's `ReconnectLogic`, which Home Assistant uses, reconnects with its backoff;
- with encryption every connection runs a fresh handshake with new ephemeral keys, so nothing of an earlier session is reused.

## Verification

What each layer covers, and what it does not:

| Layer | Runs | Covers |
|---|---|---|
| `cargo test` (CI `check`, host x86-64) | in-process server on `127.0.0.1:0`, raw TCP client, and a `snow` initiator for the encrypted tests | varints, framing, partial and oversized frames, field encoding, the entity key; a full session (hello, device info, entities, two state pushes, ping, disconnect) and two reconnects; disconnects for a message before the hello, a non-plaintext preamble, a silent client, a client that stops answering pings, and a client that drips an unfinished frame past the hello deadline; client slots released after use and after a failed thread spawn. Encrypted: the exact server hello, sessions with disconnect and reconnect, 4 clients completing handshakes in parallel while a fifth is turned away and a new one gets in after they leave; the reject frames for a wrong key, a plaintext client and an oversized handshake frame; a tampered data frame; a handshake that is not finished or not followed by a hello within the hello deadline; the key file parser and its file checks (mode, symbolic link, missing file, another device), with the key absent from every message; LAN listen allowed only with a key |
| `tools/ha-api-check.py`, CI `home-assistant-api` | host x86-64 debug build, aioesphomeapi 46.35.1 | plaintext: `status` still works; a non-loopback `--listen` is refused; two full sessions (device info, entity list, subscribed state with real uptime); an encrypted client does not connect; `ReconnectLogic` reconnecting after the agent is killed and restarted. Encrypted, with a random key written to a fresh `0600` file in a temporary directory that is removed afterwards: a missing, group-readable, other-device and short key file each stop the agent with exit 1 and without printing the key; two full sessions with `expected_name` and `expected_mac` set as Home Assistant does; a wrong key fails as `InvalidEncryptionKeyAPIError`; a plaintext client fails as `RequiresEncryptionAPIError`; 4 clients at once, a fifth turned away, then a new session; `ReconnectLogic` across an agent restart; neither key appears anywhere in the agent's log |
| the same script, CI `linux` matrix | release `armv7-unknown-linux-musleabihf` and `aarch64-unknown-linux-musl` under `qemu-arm` / `qemu-aarch64` user mode (`--runner`) | the same checks on the binaries the image ships, ARM code generation and the ARM crypto code paths included |

Everything runs on loopback; no test listens on a LAN address. QEMU user mode runs the ARM binary on the runner's kernel: `/proc/uptime`, sockets and `getrandom` are the runner's, and neither the Echo board, its kernel nor `/sys/class/net/wlan0` are emulated, so the identity is always given with `--mac`. Reading the MAC from an interface was checked by hand in Docker (`--interface eth0`, and `serve` exiting 1 when `wlan0` is missing).

Results on 2026-12-18, aioesphomeapi 46.35.1 (it sends API 1.21; the agent answers 1.12); the script ran its plaintext and encrypted parts, 77 checks:

| Where | Binary | Result |
|---|---|---|
| macOS, arm64, Python 3.13 | debug build | PASS (no `/proc`, uptime sent as missing) |
| Docker `python:3.13-slim`, Linux arm64 | release `aarch64-unknown-linux-musl`, native | PASS, uptime from `/proc/uptime` |
| Docker `python:3.13-slim`, Linux arm64 | release `armv7-unknown-linux-musleabihf` under `qemu-arm` | PASS, uptime from `/proc/uptime` |
| Docker `alpine:3.21`, Linux arm64 (first slice) | release `aarch64-unknown-linux-musl` | identity from `--interface eth0`; `serve` without `wlan0` exits 1; `[::1]` accepted |

`cargo test` passed 15 runs in a row on macOS (19 tests). Both release targets are static and stripped, at about 480 KiB (armv7, 492 432 bytes) and 475 KiB (aarch64, 487 408 bytes); Noise added about 100 KiB.

Buildroot: `post-build.sh` builds the agent with the build container's Rust (`buildroot/Containerfile`, Rust 1.100.0) and `cargo build --release --locked`, so the two new crates and their dependencies come from crates.io into the container's `CARGO_HOME`, pinned by the checksums in `Cargo.lock`, with no C code, `pkg-config` or Buildroot package needed (`snow` needs Rust 1.87 or later). That exact command, run in that container with the repository mounted read-only, built a static `aarch64` binary with no dynamic section (2026-12-18); the full image build runs in the `Image` workflow of the PR. A build host without access to crates.io needs the crates in `CARGO_HOME` beforehand (`cargo fetch --locked`); `cargo build --locked --offline` then works, which was checked on the Mac.

Not tested: a real Home Assistant (needs a change in Jakub's Home Assistant), an Echo (its kernel's `getrandom`, its Wi-Fi), a LAN listener, and handshake cost on the Echo's CPU. One known difference from ESPHome firmware: a plaintext agent closes the connection of an encrypted client without ESPHome's plaintext error frame, so aioesphomeapi reports a closed connection instead of `EncryptionPlaintextAPIError`; the connection fails either way.
