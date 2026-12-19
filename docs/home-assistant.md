# Home Assistant: the ESPHome native API

`opendot-agent serve` speaks the [ESPHome native API](https://esphome.io/components/api/) as a device, the way an ESPHome node does, so Home Assistant's ESPHome integration can adopt an Echo without a custom integration. This is the first slice from the roadmap (#21, "Rust agent speaks the ESPHome native API to Home Assistant"): identity, one diagnostic sensor and reconnection. The voice satellite exists as an opt-in protocol slice with synthetic audio only ([voice-satellite.md](voice-satellite.md)). Media, LEDs and buttons come later.

```sh
opendot-agent serve [--listen ADDR] [--name NAME] [--interface IFACE | --mac MAC] [--encryption-key-file PATH] [--voice synthetic] [--sensors SYSFS]
```

| Option | Default | Meaning |
|---|---|---|
| `--listen` | `127.0.0.1:6053` | TCP address; without `--encryption-key-file` only loopback addresses are accepted (below) |
| `--interface` | `wlan0` | network interface whose factory MAC address (`/sys/class/net/IFACE/address`) is the device identity |
| `--mac` | none | MAC address to use instead of reading an interface (tests) |
| `--name` | `opendot-` + last three MAC bytes | ESPHome node name: 1–31 lowercase letters, digits and inner hyphens |
| `--encryption-key-file` | none | file with this device's Noise key; turns on encryption for every connection ([Encryption](#encryption)) |
| `--voice` | off | `synthetic` turns on the voice satellite with generated test audio; needs `--encryption-key-file` ([voice-satellite.md](voice-satellite.md)) |
| `--sensors` | off | sysfs root to read the CPU temperature and the light channels from, `/sys` on an Echo ([Sensors](#sensors)) |

The agent logs one line per connection event to stderr and runs until it is killed. `opendot-agent status` is unchanged and still opens no sockets. Nothing starts `serve` in the image yet.

## Security

Without `--encryption-key-file` the API runs in plaintext with no password, as in the first slice. Anyone who can reach the port could read the device and, once there are controls, drive it, so `serve` then refuses every non-loopback address (`0.0.0.0`, `::`, a LAN address) and exits with status 1. The default is still `127.0.0.1:6053`, with or without a key. A test from another host without a key goes through an SSH tunnel (`ssh -L 6053:127.0.0.1:6053`).

With `--encryption-key-file` every connection is encrypted, and only then may `--listen` name a LAN or wildcard address. There is no way back to plaintext while the agent runs: the mode is chosen once at start, a plaintext client is rejected, and a key problem stops the agent at start instead of falling back.

Limits against misbehaving clients, the same in both modes:
- at most 4 connections at once; a slot is taken before the connection's thread starts and released when the slot guard drops, on every path: a normal close, an error, and a failed `thread::Builder::spawn` (the guard moves into the closure, which is dropped with the error); a panic aborts the whole process in release builds (`panic = "abort"`), so it frees every slot with it;
- a complete, valid `HelloRequest` within 10 s of `accept`, an absolute deadline: bytes of an unfinished frame do not extend it, and with encryption the whole Noise handshake has to fit in the same 10 s;
- with encryption, a connection that has not proved the key (no handshake message that decrypts with it) is closed 5 s after `accept`, so a client without the key holds a slot for at most 5 s; aioesphomeapi, and so Home Assistant, sends its hello and handshake message in its first write, so a real client is never near this limit, and once it has proved the key it keeps the rest of the 10 s for its `HelloRequest`;
- frames up to 16 KiB of message; with encryption, handshake frames up to 128 bytes (ESPHome's own limit) and data frames up to 16 KiB plus the 4-byte header and the 16-byte tag; any other message before the hello, or a preamble of the other mode, closes the connection;
- 10 s for each write.

### Four slots on the LAN

The four slots are shared by everyone who can reach the port, before anyone has shown a key. A host on the LAN that opens four connections and sends nothing useful takes every slot for 5 s, and by opening new ones as soon as the agent closes them it can keep Home Assistant out for as long as it keeps doing so: the agent then turns new connections away, and Home Assistant retries with its backoff. It learns nothing and changes nothing, since without the key it never gets past the handshake, but it can deny service. There is no per-address limit and no eviction of the oldest unproven connection; network isolation (the Echo on a segment only Home Assistant reaches, or a firewall on port 6053) is the remedy for now. Measured by `tools/ha-api-check.py`: four connections that only send the client hello are closed after 5.0 s, then Home Assistant's client connects.

## Encryption

The agent speaks ESPHome's Noise transport, the one Home Assistant uses when an ESPHome device has an `api: encryption: key:`:
- `Noise_NNpsk0_25519_ChaChaPoly_SHA256`, the agent is the responder, prologue `NoiseAPIInit\0\0`, the 32-byte key as PSK 0;
- frames are `0x01`, a big-endian 16-bit length and the payload; the client's empty hello frame is answered with the server hello `0x01`, node name, `\0`, MAC as 12 lower-case hex digits, `\0`;
- the client's handshake frame is `0x00` and the Noise message; the agent answers `0x00` and its own message, or `0x01` and a reason, then closes: `Handshake MAC failure` for a wrong key (aioesphomeapi raises `InvalidEncryptionKeyAPIError`, Home Assistant asks for the key again), `Bad indicator byte` for a plaintext client (`RequiresEncryptionAPIError`), `Bad handshake packet len`, `Empty handshake message`, `Bad handshake error byte`, `Handshake error`;
- after the handshake each message is encrypted as message type (16 bits), length (16 bits) and the protobuf, big-endian; a frame that fails to decrypt, or whose length field does not match, closes the connection without an answer.

The Noise state machine, X25519, ChaCha20-Poly1305 and SHA-256 come from [`snow`](https://github.com/mcginty/snow) 0.10.3 with only those primitives enabled (no AES-GCM, BLAKE2 or other resolvers); the ephemeral key comes from the kernel through `getrandom`. `base64` decodes the key. The whole dependency tree is pure Rust (`libc` only for system calls: `getrandom`, and the agent's own non-blocking open of the key file), static with musl; licences are in `docs/upstream.md`. What "verified" means here:
- `snow` is the Noise library most Rust projects use, and WallView already runs it with Home Assistant; its README states it **has not had a formal audit**. Its primitives come from RustCrypto and dalek-cryptography; of them, `chacha20poly1305` names an NCC Group audit (of an earlier version) in its README;
- the RustSec advisories for `snow` (RUSTSEC-2024-0011, RUSTSEC-2026-0626), `curve25519-dalek` (RUSTSEC-2024-0344, RUSTSEC-2026-0620), `chacha20` and `sha2` all name older versions; the locked versions are patched (checked 2026-12-18). RUSTSEC-2026-0626 concerns reuse of a `HandshakeState` after an error, which the agent never does: any handshake error ends the connection;
- interoperability is tested against an independent implementation: aioesphomeapi uses the Python `noiseprotocol` package on top of `cryptography` (OpenSSL).

### The key file

```text
AA:BB:CC:DD:EE:FF <base64 of 32 random bytes>
```

One line: the MAC address of the device the key belongs to and the key in standard base64 (44 characters, the same string Home Assistant asks for). The agent refuses to start (exit 1) when the file is missing, is a symbolic link or not a regular file (a FIFO, a device, a directory; checked before opening, and again on the opened file, which is opened with `O_NONBLOCK | O_NOFOLLOW` so a file swapped in between cannot block the start or redirect it), can be read by group or others (`chmod 600`), is larger than 256 bytes, holds more than one line, names another device's MAC (the identity of `--interface` or `--mac`), or the key is not valid base64, not 32 bytes, or all zeros (the well-known key of ESPHome's provisioning). The messages name the path and the reason, never the key or the file's contents, and the key is not logged at any later point.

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
| `ListEntitiesRequest` | one sensor (four with `--sensors`), then `ListEntitiesDoneResponse` |
| `SubscribeStatesRequest` | the sensor state at once, then every 60 s |
| `PingRequest` | `PingResponse` |
| `DisconnectRequest` | `DisconnectResponse`, then close |
| voice assistant messages | ignored, and no voice feature is advertised, unless `--voice` is given ([voice-satellite.md](voice-satellite.md)) |
| anything else | ignored |

The sensor is **Uptime**: object id `uptime`, key `fnv1("uptime")` as ESPHome computes entity keys, unit `s`, device class `duration`, state class `total_increasing`, entity category diagnostic. Its value is the whole seconds of `/proc/uptime`; when that cannot be read the state is sent with `missing_state`, never as 0.

Home Assistant keys a config entry on the MAC address, so the identity comes from the factory Wi-Fi address that `wlan0` carries (PR #20), and stays the same across restarts and updates. If the interface or its address is missing, `serve` exits instead of inventing one.

### Sensors

`--sensors /sys` adds three diagnostic sensors with state class `measurement`. The reading is `thermal::read` and `light::read` of [`opendot-peripherals`](peripherals.md), which find the devices by `type` and `name`, never by number, and write nothing.

| Object id | Value |
|---|---|
| `cpu_temperature` | the `cpu-thermal` zone in °C, device class `temperature`. It is the hottest sensor of the SoC, **not the room** |
| `light_channel_0_raw`, `light_channel_1_raw` | the raw counts of the TSL2540, without a unit or device class. **They are not lux**, and counts taken with another gain or integration time must not be compared |

- Each device has its own thread that reads it every 10 s; connections only look at the last sample, once a second. A read that is slow or hangs (the first light read after power-up takes about 0.8 s) holds up neither the other device nor voice.
- A state is sent after `SubscribeStatesRequest` and then only when it changes.
- A value is sent with `missing_state` when the device is absent or there twice, when a read fails, when the value or the light settings are not what the driver can give, when the sample is older than 30 s counted from the start of its read, and before the first sample. One light channel at 65535, the register limit, is missing on its own. Home Assistant shows these as "unknown"; "unavailable" means the connection is gone.
- Nothing is kept over a restart. A device that comes back, under any number, is found at the next sample.
- A change between reading and failing, and the light settings whenever they change, go to the log once.

**A light count of 0 is sent as 0.** Two passive snapshots of the bench Echo (6.12.120, 2026-12-19, 12.78 s apart) had both channels at 0 with `calibscale` 256 and 0.721 s, and the CPU zone at 33120 and 32984. That shows the files can be read, not that the sensor reacts to light: 0 can be darkness, the cover, or a sensor that measures nothing, and the agent cannot tell them apart.

`tools/ha-sensors-check.py AGENT` runs this against aioesphomeapi on a synthetic sysfs with the bench values: the metadata, repeated reading, invalid and limit values, removal and return under other numbers, both reads hanging during a paced voice run, going stale, recovery, an agent restart under `ReconnectLogic` with a sensor missing, and a new session.

#### With a real Home Assistant Core

```sh
RUSTFLAGS="-C target-feature=+crt-static" cargo build --locked --target x86_64-unknown-linux-gnu
tools/ha-core-sensors-check.sh target/x86_64-unknown-linux-gnu/debug/opendot-agent [SNAPSHOT_DIR]
```

The script runs `tools/ha-core-sensors-check.py` in the official Home Assistant 2026.12.2 image. It never pulls the image, so the pinned digest has to be there already. Isolation is as in [voice-satellite.md](voice-satellite.md#real-home-assistant-core): an internal network with no way out and no DNS, a read-only root file system, no capabilities, throwaway keys in a `tmpfs`. In addition an empty `tmpfs` covers `/sys`, so nothing in the container can read the host's. It runs at nice 19 on one CPU (the last one, or `CHECK_CPU`), takes about 5 minutes and is not part of CI because the image has 3.7 GB.

`SNAPSHOT_DIR` holds the two raw snapshots of the bench Echo. They are not in the repository; the check finds them by SHA-256, fails if one is missing and replays their `/sys` lines into a temporary directory. Without the argument it uses the same values from `ha-sensors-check.py` and says so.

| Real | Replaced |
|---|---|
| Home Assistant Core: start-up, config flow and entries, device and entity registry, state machine | the Echo, its drivers and its sysfs: regular files with the content of the snapshots, then made-up values; a FIFO stands for a read that hangs |
| the `esphome` integration and aioesphomeapi 46.30.0 over Noise | the network: loopback in one container |
| the agent's x86-64 debug build as a separate process, with its 10 s, 30 s and 1 s timing | the person: the test calls the config flow in-process |

| Situation | CPU temperature | Light channels 0 and 1 |
|---|---|---|
| `--sensors` not given, or dropped later | no entity in the registry or the state machine | the same |
| snapshots 1 and 2 | 33.12 and 32.984 °C, shown with one decimal | 0 and 0, not "unknown" |
| -274000 in the zone, then 65535 in channel 0 | unknown | 0 and 0, then unknown and 0 |
| both devices removed, then back under other numbers | unknown, then the value | the same |
| one device's read hangs | unknown once the sample is older than 30 s; light goes on | the same the other way round |
| agent killed | unavailable | unavailable |
| agent back without a light sensor | the new value | unknown, then the new values once it appears |
| agent stopped with its connection open | unavailable after about 2 minutes, then only the new value | the same |
| entry disabled and enabled, Home Assistant restarted | only the new value | the same |

Every change of state is recorded, and distinct values in the three sensors show that none is swapped or repeated from before a reconnect. The registry entries keep their ids, so nothing is duplicated. Home Assistant is restarted as a new process on the same configuration.

- **A stopped agent is noticed late.** Home Assistant finds a silent connection by its own pings, which took about 2 minutes; until then it shows the last value, older than the 30 s the agent allows. The agent cannot change that while it does not run.
- The state machine has `33.1199989318848` for 33.12, because ESPHome sends a float32. The interface rounds it to the suggested decimals.

Result on 2026-12-19, x86-64 debug build: PASS with the snapshots (76 checks, then 34 after the restart of Home Assistant) and without them (75 and 34). As a control, three agents broken on purpose each failed the check: the channels swapped, 0 sent as missing, and no age limit.

Not covered: an Echo with its drivers and timing, a light sensor that reacts to light, Jakub's Home Assistant, its web interface, mDNS, and a network with loss. Voice at the same time has its own check, below.

#### Voice and the sensors together in Home Assistant Core

```sh
RUSTFLAGS="-C target-feature=+crt-static" cargo build --locked -p opendot-agent --features simulated-voice-input --target x86_64-unknown-linux-gnu
tools/ha-core-voice-sensors-check.sh target/x86_64-unknown-linux-gnu/debug/opendot-agent
```

One agent has `--voice simulated-ul9` (the real clock, [voice-input.md](voice-input.md)) and `--sensors` on a synthetic sysfs, and one Home Assistant 2026.12.2 uses both over Noise. `tools/ha-core-voice-sensors-check.py` takes its steps and limits from `ha-core-input-check.py` and `ha-core-sensors-check.py` and adds no tolerance of its own. Image, isolation, throwaway keys and the empty `/sys` are as above. It takes about 4 minutes and 320 MiB, at nice 19 on one CPU: the one that was idle the most in the 5 s before, or `CHECK_CPU`.

| Situation | Voice | Sensors |
|---|---|---|
| new values during a run | a complete run | each changes once, between the first and the last audio frame at the STT |
| both reads hang before the start | a complete run | keep their values |
| the samples pass 30 s during a run | a complete run | each becomes unknown once, during the audio |
| both reads still hang | a complete run without any value | stay unknown |
| the reads return during a run | a complete run | each gets its new value once, during the audio |
| mute during a run, both reads hanging (the switch reports after 100 and after 250 ms) | no transcript, no intent, nothing captured after the press; a start is refused | age to unknown and come back while muted, which starts nothing |
| release | nothing for 2 s, then a new start gives a complete run | |
| entry disabled during a run, then enabled | nothing by itself, then a complete run | only the new values |
| agent killed during a run, restarted with both reads hanging | nothing by itself, then a complete run | unknown, then the first samples during another run |

A complete run starts and ends normally, and has exactly one STT call and one intent. The STT gets exactly the frames asked for, and every sample is the one the simulated microphones must give at that frame, without a gap or a repeat. That a read hangs is read from the kernel (both reader threads wait in the FIFO), not assumed. At the end the accepted starts equal the STT calls, the complete runs equal the intents, and the 10 registry entries are the ones from the beginning. The check fails if a key or raw bytes reach a log.

**The check needs a CPU that is free in time.** The simulated microphones keep real time, so when the host holds the agent back for about 100 ms, the gate closes as `unsynced` and the run ends, as it should. This is not hidden or retried. The last lines say how long the agent's threads waited for the CPU and the longest wait. Only the scheduler adds to that number; a thread that waits for a lock or a read inside the agent does not. A FAIL with `unsynced` and a longest wait of about 100 ms or more is the host: repeat it on a quieter CPU. A FAIL with a short wait is a real one.

Result on 2026-12-19, x86-64 debug build, on a host busy with other work: PASS with 371 checks in 5 of 6 runs of this version. In the sixth the agent's threads waited up to 115 ms for the CPU, the capture came 107 ms late and the gate closed as `unsynced`. Earlier versions without that measurement failed on a late capture once in 4 runs on the idlest CPU (514 ms late) and twice in 4 runs on the last CPU, which other jobs also used (up to 16 s late); there the cause is likely the same but was not measured. In the passing runs the newest sample at the STT was captured 256 to 288 ms before the press when the switch reports after 100 ms, and 122 to 130 ms before it when it reports after 250 ms.

As a control, six agents broken on purpose failed, each where it should: both hung reads stop the connection, one read keeps the other from starting, no age limit, a start by itself after the release, one changed sample value, and the light channels swapped. So did a copy of the check that logged the key.

**A run cut by a lost connection may still become an intent.** When the entry is disabled during a run, Home Assistant treats the audio it has as a finished sentence; in some runs its one intent was handled, in others it was cancelled first. This is Home Assistant's behaviour, the same without sensors ([voice-satellite.md](voice-satellite.md)), so the check prints the number and does not judge it. Mute is not affected: there the pipeline is aborted.

Not covered: an Echo, its drivers, microphones and switch, a real speech engine, a network with loss, several clients, and sensors read while the CPU is under the load of real audio processing.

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
| `cargo test` (CI `check`, host x86-64) | in-process server on `127.0.0.1:0`, raw TCP client, and a `snow` initiator for the encrypted tests | varints, framing, partial and oversized frames, field encoding, the entity key; a full session (hello, device info, entities, two state pushes, ping, disconnect) and two reconnects; disconnects for a message before the hello, a non-plaintext preamble, a silent client, a client that stops answering pings, and a client that drips an unfinished frame past the hello deadline; client slots released after use and after a failed thread spawn. Encrypted: the exact server hello, sessions with disconnect and reconnect, 4 clients completing handshakes in parallel while a fifth is turned away and a new one gets in after they leave; the reject frames for a wrong key, a plaintext client and an oversized handshake frame; a tampered data frame; a handshake that is not finished or not followed by a hello within the hello deadline; the key file parser and its file checks (mode, symbolic link, directory, missing file, another device), with the key absent from every message; a FIFO refused within a 2 s limit, both before opening and by the check after a non-blocking open, which fails without the fix; four clients without the key closed at the handshake deadline, then a new client served, and a client that proved the key keeping the longer hello deadline; LAN listen allowed only with a key |
| `tools/ha-api-check.py`, CI `home-assistant-api` | host x86-64 debug build, aioesphomeapi 46.35.1 | plaintext: `status` still works; a non-loopback `--listen` is refused; two full sessions (device info, entity list, subscribed state with real uptime); an encrypted client does not connect; `ReconnectLogic` reconnecting after the agent is killed and restarted. Encrypted, with a random key written to a fresh `0600` file in a temporary directory that is removed afterwards: a missing, group-readable, other-device and short key file each stop the agent with exit 1 and without printing the key; two full sessions with `expected_name` and `expected_mac` set as Home Assistant does; a wrong key fails as `InvalidEncryptionKeyAPIError`; a plaintext client fails as `RequiresEncryptionAPIError`; 4 clients at once, a fifth turned away, then a new session; four raw connections that send only the client hello hold every slot, are closed at the 5 s handshake deadline, and a session follows; `ReconnectLogic` across an agent restart; neither key appears anywhere in the agent's log |
| the same script, CI `linux` matrix | release `armv7-unknown-linux-musleabihf` and `aarch64-unknown-linux-musl` under `qemu-arm` / `qemu-aarch64` user mode (`--runner`) | the same checks on the binaries the image ships, ARM code generation and the ARM crypto code paths included |

Everything runs on loopback; no test listens on a LAN address. QEMU user mode runs the ARM binary on the runner's kernel: `/proc/uptime`, sockets and `getrandom` are the runner's, and neither the Echo board, its kernel nor `/sys/class/net/wlan0` are emulated, so the identity is always given with `--mac`. Reading the MAC from an interface was checked by hand in Docker (`--interface eth0`, and `serve` exiting 1 when `wlan0` is missing).

Results on 2026-12-18, aioesphomeapi 46.35.1 (it sends API 1.21; the agent answers 1.12); the script ran its plaintext and encrypted parts, 88 checks:

| Where | Binary | Result |
|---|---|---|
| macOS, arm64, Python 3.13 | debug build | PASS (no `/proc`, uptime sent as missing) |
| Docker `python:3.13-slim`, Linux arm64 | release `aarch64-unknown-linux-musl`, native | PASS, uptime from `/proc/uptime` |
| Docker `python:3.13-slim`, Linux arm64 | release `armv7-unknown-linux-musleabihf` under `qemu-arm` | PASS, uptime from `/proc/uptime` |
| Docker `alpine:3.21`, Linux arm64 (first slice) | release `aarch64-unknown-linux-musl` | identity from `--interface eth0`; `serve` without `wlan0` exits 1; `[::1]` accepted |

`cargo test` passed 10 runs in a row on macOS (21 tests). Both release targets are static and stripped, at about 480 KiB (armv7, 492 736 bytes) and 475 KiB (aarch64, 487 728 bytes); Noise added about 100 KiB.

Buildroot: `post-build.sh` builds the agent with the build container's Rust (`buildroot/Containerfile`, Rust 1.100.0) and `cargo build --release --locked`, so the new crates (`snow`, `base64`, `libc` and their dependencies) come from crates.io, pinned by the checksums in `Cargo.lock`, with no C code, `pkg-config` or Buildroot package needed (`snow` needs Rust 1.87 or later). That exact command, run in that container with the repository mounted read-only, built a static `aarch64` binary with no dynamic section (2026-12-18); the full image build runs in the `Image` workflow of the PR.

**Limit: the image build needs crates.io.** `tools/build-image.sh` runs each build in a fresh `docker run --rm` container whose `CARGO_HOME` (`/usr/local/cargo`) starts empty and is discarded afterwards; only the repository and the output directory are mounted. A `cargo fetch` on the host fills the host's `CARGO_HOME`, not the container's, so it does not help. Checked 2026-12-18: the same command in that container with `--network none` fails with `Could not resolve host: index.crates.io`. The first slice had no dependencies and built offline; with this PR the build host must reach crates.io, which the HP Prodesk build host and GitHub Actions do. An offline image build would need the crates vendored or a cache mounted into the container; neither is part of this PR.

The voice satellite ([voice-satellite.md](voice-satellite.md)) and the [sensors](#with-a-real-home-assistant-core) are tested with a real Home Assistant Core in a container, the config flow and the entities included. Not tested: Jakub's Home Assistant, an Echo (its kernel's `getrandom`, its Wi-Fi), a LAN listener, and handshake cost on the Echo's CPU. One known difference from ESPHome firmware: a plaintext agent closes the connection of an encrypted client without ESPHome's plaintext error frame, so aioesphomeapi reports a closed connection instead of `EncryptionPlaintextAPIError`; the connection fails either way.
