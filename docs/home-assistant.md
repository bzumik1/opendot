# Home Assistant: the ESPHome native API

`opendot-agent serve` speaks the [ESPHome native API](https://esphome.io/components/api/) so Home Assistant can use its ESPHome integration. The image service provides device identity and uptime. The agent can also report sensors from sysfs when explicitly configured. The [voice satellite](voice-satellite.md), [announcements](announcements.md), [media player](media-player.md) and [panel](voice-peripherals.md) have separate simulation modes. See [recovery limits](recovery-limits.md) for what has run on hardware.

To see the options compiled into a particular binary, use one of these commands.

```sh
opendot-agent --help
opendot-agent status --help
opendot-agent check --help
opendot-agent serve --help
```

Each command accepts `-h` in place of `--help`. Help alone writes to standard output and exits successfully before service setup. An option value that happens to be `--help` still goes through normal validation. A missing or unknown command prints usage on standard error and exits with code 2.

These are the default build's service options.

| Option | Default | Meaning |
|---|---|---|
| `--listen` | `127.0.0.1:6053` | TCP address; without `--encryption-key-file` only loopback addresses are accepted (below) |
| `--interface` | `wlan0` | network interface whose factory MAC address (`/sys/class/net/IFACE/address`) is the device identity |
| `--mac` | none | MAC address to use instead of reading an interface (tests) |
| `--name` | `opendot-` + last three MAC bytes | ESPHome node name: 1–31 lowercase letters, digits and inner hyphens |
| `--encryption-key-file` | none | file with this device's Noise key; turns on encryption for every connection ([Encryption](#encryption)) |
| `--mdns` | none | advertise the API over mDNS with the IPv4 address of this interface ([mDNS](#mdns)); needs `--encryption-key-file` and a `--listen` address others can reach |
| `--mdns-listen` | `0.0.0.0:5353` | UDP address of the mDNS responder (tests put it on loopback) |
| `--voice` | off | `synthetic` turns on the voice satellite with generated test audio; needs `--encryption-key-file` ([voice-satellite.md](voice-satellite.md)) |
| `--timers` | off | `memory` or a state file: keeps the timers of Assist; needs `--voice`. Read the known limit in [timers-alarms.md](timers-alarms.md) before switching it on |
| `--sensors` | off | sysfs root to read the CPU temperature, the light channels, the thermistors and the accelerometer from, `/sys` on an Echo ([Sensors](#sensors)); sets the accelerometer to 100 Hz |
| `--room-temperature` | none | calibration of the room temperature for this unit ([sensors-ha-entities.md](sensors-ha-entities.md#options)); needs `--sensors` |
| `--proc` | `/proc` | where the room temperature gets the uptime and the playback state from, and `--diagnostics` the memory and the Wi-Fi signal (tests); needs `--sensors` or `--diagnostics` |
| `--diagnostics` | off | sysfs root to read six diagnostic values from, `/sys` on an Echo; reads only ([power-thermal-diagnostics.md](power-thermal-diagnostics.md#entities-in-home-assistant)) |
| `--acoustic-report` | none | file with the noise floor of a capture, for a day after it ([power-thermal-diagnostics.md](power-thermal-diagnostics.md#noise-floor-in-home-assistant)); needs `--diagnostics` |
| `--ultrasound-presence` | off | `hardware` adds an occupancy entity that stays unknown in this version, with the reason ([ultrasound-presence.md](ultrasound-presence.md#in-home-assistant)); needs `--sensors` |
| `--playback-disabled` | off | no value; no announcement, answer, timer sound or ultrasound is played |

The agent logs one line per connection event to stderr and runs until it is killed. `opendot-agent status` is unchanged and still opens no sockets. On the Echo, `S60opendot-agent` starts `serve` ([The service on the Echo](#the-service-on-the-echo)).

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

The key never goes into the repository, not even into the ignored `local/` directory, and never into an image: each Echo has its own key, kept in `userdata` so that it survives updates of the system slots ([Provisioning the key](#provisioning-the-key)).

Not taken from WallView, which also speaks Noise (`agent/src/esphome/frame.rs` there): its plaintext adoption and the all-zero-key provisioning through `NoiseEncryptionSetKeyRequest`, which let anyone on the network who reaches a new device first set its key; the agent therefore answers `api_encryption_supported` false and ignores that request. Also different: the handshake has to finish within the absolute hello deadline, handshake frames are capped at 128 bytes instead of 64 KiB, and a data frame whose length field disagrees with its size is rejected instead of truncated.

The key stays in the process's memory for its lifetime and is not wiped on exit.

## Provisioning the key

`tools/opendot-api-key.sh` makes and installs one key per Echo:

```sh
tools/opendot-api-key.sh new AA:BB:CC:DD:EE:FF ~/.local/share/opendot/keys/echo1.key
tools/opendot-api-key.sh show ~/.local/share/opendot/keys/echo1.key
tools/opendot-api-key.sh install ~/.local/share/opendot/keys/echo1.key root@ECHO [/data]
tools/opendot-api-key.sh install-ram ~/.local/share/opendot/keys/echo1.key root@ECHO
```

- `new` takes the Echo's Wi-Fi MAC address (the identity the agent reads from `wlan0`; under TECHO5 `cat /sys/class/net/wlan0/address` shows the same factory address) and writes a fresh key from `/dev/urandom` with `umask 077` and mode `0600`. It refuses a folder inside this repository or any other git work tree, an existing file (a key is never overwritten; delete it on purpose to replace it), and a group, all-zero or all-ones MAC. It does not print the key.
- `show` prints only the base64 key, for the one moment Home Assistant asks for it; it refuses a file that is not mode `0600`.
- `install` runs under TECHO5, which mounts `userdata` read-write (OpenDot only reads it, except in the [writable userdata](writable-userdata.md) build). Over SSH it checks that the Echo's `wlan0` has the MAC the key names, refuses symbolic links on the way, writes `DATA/opendot/api.key` (folder `0700`, file `0600`) atomically through a `.new` file and runs `sync`. The key goes over the SSH session's standard input, not on the command line. `DATA` is where TECHO5 mounts `userdata`, `/data` by default; check it with `mount` under TECHO5 first, since this was not tried on an Echo. Changing a file on `echo1` needs the Echo lock (`CLAUDE.md`).

- `install-ram` is the temporary variant for an Echo that runs OpenDot and has no TECHO5 to write `userdata` (the former USB bench Echo had no installed `S60opendot-agent` on 21 December 2026, so `install-ram` has not been tried there): it writes nothing to flash. Over SSH it checks the `wlan0` MAC as `install` does, that `/` is OpenDot's overlay with its upper layer in RAM (an `overlay` root whose `upperdir` is stage 1's `/mnt/overlay/upper` on tmpfs), that `/etc` is not a separate mount and that `S60opendot-agent` exists; then it writes `/etc/opendot/api.key` (`0600`, through a `.new` file) and runs `S60opendot-agent restart`, which starts the agent in the network mode, and `S60opendot-agent check encrypted`. Storing and activating are reported apart: `stored …` once the file is in RAM, and `activated: …` with status 0 only when an agent listens on port 6053 with the key. `NOT ACTIVATED` with status 4 means that the service did not restart, so an agent that still runs keeps its old key, or none; status 5 means that the service restarted but no agent serves with the key (a key the agent refuses, a port that is taken, `wlan0` not ready). In both cases the new file stays stored and is used at the next start of the agent. The key is never printed. The key lives in RAM until the next start of the Echo; after any reboot or watchdog reset the agent is back on loopback only until `install-ram` runs again. The same key file on the Mac is reused, so Home Assistant's entry stays valid. `userdata` stays read-only and the watchdog is not touched: the restart does not stop Wi-Fi or Dropbear, which are all its health rule looks at.

At the next OpenDot start, stage 1 imports `userdata`'s `opendot/api.key` to `/etc/opendot/api.key` in the tmpfs overlay, and the service finds it. Only a regular file (not a link) of 1 to 256 bytes is imported. A larger file is refused and never cut. The mode of the source file is not filtered, so provision it private (`install` writes `0600`). Stage 1 copies the bytes to a private `.new` file, sets mode `0600` and renames it into place, so a partly written key never has the final name. A refused or missing file leaves a clean image without a key. The agent then runs on loopback only without mDNS, and the local encrypted health probe fails (see the table below). If the cleanup after a failed import also fails, an unused private `.new` or `.probe` file can stay in RAM. Stage 1 checks only the type and size of the file, so its content is not checked until the agent starts. `post-build.sh` removes any `/etc/opendot/api.key` from the image, so an image never carries one. To revoke a key: delete `opendot/api.key` under TECHO5 (or `install` a new one), restart OpenDot, and re-enter the new key in Home Assistant; without a file the agent goes back to loopback only.

What was tried for this import, all on synthetic fixtures.

- **Init and build checks.** 1220 of 1220 synthetic checks of `init` passed. The build checks passed 24 of 24 on the previous version of the patch with the same `init`, before the extra tests were added. Tools missing on the host were taken from an isolated container.
- **Host agent and supervisor.** A real debug build of `opendot-agent` and the unmodified `opendot-agent-supervise` ran on the output of the synthetic stage 1 runs for both trial slots, 12 cases in all. Keys of 63 and 256 bytes started the agent in the encrypted network mode. A missing file, a 257 byte file, a failed read and a failed rename left no key, and the agent ran on loopback only, where the supervisor probe and `opendot-agent check` failed. The first run was invalid and not counted. After the harness variables and the private `awk` were fixed, the second run passed 399 of 399 checks.
- **QEMU boots.** 4 counted boots of the actual candidate `init` passed in synthetic aarch64 QEMU, with a synthetic read-only UBIFS `userdata`, a tmpfs overlay, the same fixture SquashFS in both trial slots and a real `switch_root`. In each slot a nonsecret 256 byte key was copied exactly and a 257 byte key was absent. A separate P0 preflight harness also passed.
- **Not shown.** Real flash, Home Assistant, the signed boot chain, deployed persistence and an actual slot commit were not tried.

Keep the key files on the trusted machine outside every repository and backup that is shared (`~/.local/share/opendot/keys/` is a suggestion, not a requirement).

## Checking the local encrypted service

`opendot-agent check` takes no options. It uses the MAC of `wlan0`, the default device name and the matching key from `/etc/opendot/api.key`. It connects only to the IPv4 loopback listener on port 6053. A fresh Noise exchange must return the expected server identity. The encrypted hello, ping, disconnect and connection close must all finish within a single 1.5 s network deadline. Exit status 0 means success, 1 means the check failed, and 2 means invalid usage. This check occupies one of the four client slots. If all slots are busy, the caller must try again later.

`opendot-agent-supervise probe` also requires the supervised agent to own the listener before and after the exchange, with the same supervisor and child PIDs. A missing key, a stale key in a running process, a stopped agent and a plaintext listener all fail. The existing `S60opendot-agent check encrypted` checks the listener and startup arguments only. The [boot record check](bootctl.md#device-health-before-a-write) needs a live answer. Neither local check demonstrates that a remote controller can reach the device.

## The service on the Echo

`/etc/init.d/S60opendot-agent` (after `S41wifi` and Dropbear's `S50dropbear`) starts `/usr/sbin/opendot-agent-supervise` in the background, with its output through `logger -t opendot-agent` into BusyBox `syslogd` (`/var/log/messages` on tmpfs, which `syslogd` rotates by size: Buildroot's default BusyBox configuration has `FEATURE_ROTATE_LOGFILE`, checked with the image of `f127b31`); `post-build.sh` stops the build if `flock`, `logger`, `syslogd` or its start script are missing. `start` returns once the supervisor has written its PID file `/run/opendot-agent.pid` (up to 5 s, else it prints `FAIL`), so a `start` right after another finds it running. `OK` means that the supervisor runs, not that the agent has accepted the key. `stop` runs `opendot-agent-supervise stop`, which sends `TERM` both to the supervisor and to the process it is running (the agent, or the `sleep` of the backoff), whose PID the supervisor keeps in `/run/opendot-agent.child`, and waits about 5 s for both to end (the agent ends within 4 s of a `TERM`); `restart` re-reads the key. Signalling both closes the race of a `TERM` that arrives while the supervisor starts the agent: a shell runs a trap only between commands, and BusyBox `ash` can leave a signal that arrives just before `wait` pending until the child exits on its own (seen once in about 150 stops under BusyBox 1.36 while only the supervisor was signalled: it did not end, and its agent was left behind once it was killed). The supervisor's own trap still covers the other side: a `TERM` before the PID is recorded marks the stop, and the agent is killed as soon as it has been started. The supervisor removes its PID files only when they are its own, and ignores `SIGPIPE`, so a dead `logger` costs the log, not the agent.

What the service guarantees when something goes wrong (`tools/test-agent-init.sh`):
- **A failed stop is a failed restart.** When the agent or the supervisor does not end in time, `stop`, `restart` and `reload` print `FAIL` and return 1, and nothing new is started: the old agent may still run with its old configuration. The supervisor stays marked as stopping (`/run/opendot-agent.pid.stopping`), so a `start` in that state prints `FAIL (still stopping)` instead of "already running". Nothing is killed with `SIGKILL`; run `restart` again.
- **One supervisor.** `start`, `stop`, `restart` and `reload` hold a lock (`flock` on `/run/opendot-agent.lock`) for their whole duration, so of several starts at once one starts the service and the others find it running. A command that waits more than about 30 s for the lock fails. The supervisor itself refuses to start beside a running one.
- **Leftover PID files.** A PID is signalled only if `/proc` shows that it is the supervisor, its child, or the agent's `serve`; after a crash the number may belong to another process. Files that name nothing of ours are removed. If the supervisor was killed and its agent survived, `stop`, `start` and `restart` end that agent first, so it cannot keep port 6053 with an old key; if it does not end, they fail. On a system without `/proc` (the tests on macOS) the PID is taken as it is.
- **Running is not serving.** `S60opendot-agent check` waits up to about 5 s for the supervisor's current agent to listen on port 6053 and says whether it serves encrypted on the network or on loopback only; `check encrypted` fails for the latter.

The supervisor:
1. waits until `S41wifi` has settled the address of `wlan0` (it writes `/run/wifi/address-set` after `set_mac`, and removes it when it starts), so the agent does not read the address while `S41wifi` is still changing it. When `S41wifi` finds no factory or kept address, or cannot set it, `wlan0` keeps the driver's address and the agent takes that: with a key, the key names the factory MAC and the agent refuses to start (logged, retried every 60 s, never plaintext on the network); without a key, the agent is on loopback only anyway. Both show in the log; the fix is on the `S41wifi` side. If `wlan0` never appears, the marker is never written and the agent is not started;
2. picks the mode at every start, from the key file only:

| `/etc/opendot/api.key` | Agent started as | Reachable |
|---|---|---|
| missing | `serve --interface wlan0 --listen 127.0.0.1:6053` | loopback only (an SSH tunnel), no mDNS |
| present, any kind (also a broken link or a bad file) | `serve --interface wlan0 --listen 0.0.0.0:6053 --encryption-key-file /etc/opendot/api.key --mdns wlan0` | the network, encrypted, advertised |

   a key file that the agent refuses stops it with status 1, and the supervisor tries again later; it never falls back to plaintext on the network;
3. starts the agent again whenever it exits, after 1 s, then 2, 4, … up to 60 s between tries; a run of 60 s or longer resets the delay to 1 s. Each start and exit is logged with the status.

**Wi-Fi loss and return.** The agent listens on the wildcard address, so nothing restarts when Wi-Fi drops, `wpa_supplicant` reassociates, `udhcpc` renews or gets another address, or the link goes down and up (the [Wi-Fi recovery service](wifi-recovery.md) does the last three): connections from Home Assistant end by its own timeout or the agent's 90 s silence limit, and Home Assistant reconnects. The mDNS responder checks `wlan0` every second: it stops answering while the interface is down, not running or without an IPv4 address, and announces itself when an address comes (back) or changes: twice, 1 s apart, and again 180 s and 600 s later. The late ones are for Home Assistant, which ignores a new address as long as it believes the old connection is alive (65 to 92 s in the tests) and does not look at a repeated record it still has in its cache (`A` lives 120 s). With only the first two it kept trying the old address for the 180 s the check waited; with the late ones it followed about 182 s after the change. The gaps at least double and there are four announcements, as RFC 6762 section 8.3 asks.

**Watchdog and network loss.** Stage 1 checks local liveness every five seconds. It requires `wlan0`, running `wpa_supplicant` and `udhcpc` processes, and a listener on TCP port 22. After the 180-second startup grace period, 60 seconds since the last healthy check can stop watchdog feeding if a local requirement is still missing. Losing association, an IPv4 address or the default route alone does not stop feeding.

If the network was up during this boot and then stays down continuously for an hour while the supervisor is feeding, it requests an orderly reboot. Recovery clears that timer. A committed boot that never gets online does not start the timer. Trial confirmation and commit deadlines still apply independently. See [the boot policy](mainline-uboot.md) and [the recovery limits](buildroot.md). The Linux test `cargo test --locked -p opendot-bootctl --test supervisor` exercises the C supervisor with a simulated clock and intercepted watchdog and reboot calls. It checks a full day offline at selected timestamps and a second outage after recovery.

## mDNS

With `--mdns IFACE` the agent answers mDNS (RFC 6762/6763) for one service, the way ESPHome firmware does, so Home Assistant discovers it and follows its address:
- `PTR _esphomelib._tcp.local` → `NAME._esphomelib._tcp.local` (and `_services._dns-sd._udp.local` → `_esphomelib._tcp.local`), TTL 4500 s;
- `SRV` → port of `--listen`, target `NAME.local`, TTL 120 s; `A NAME.local` → the interface's IPv4 address, TTL 120 s;
- `NSEC NAME.local` → only an `A` record exists (RFC 6762 section 6.1), TTL 120 s. It answers a question for any other type of this name, such as `AAAA`. Without it macOS waits for an IPv6 address: about 2.4 s at its first lookup of the name and 5 s at each later one;
- `TXT`, TTL 4500 s: `friendly_name`, `mac` (12 lower-case hex digits, which Home Assistant keys the entry on), `api_encryption=Noise_NNpsk0_25519_ChaChaPoly_SHA256` (Home Assistant then asks for the key), `network=wifi`, `board=cannoli`, `project_name=opendot.agent`, `project_version`.

It answers questions for those names (`PTR`, `SRV`, `TXT`, `A`, `ANY`, and for `NAME.local` every other type with the `NSEC` record), as a multicast response to the group, a unicast response when the question asks for one, and a legacy unicast response (question echoed, TTL at most 10 s) to a query from a port other than 5353. It ignores responses, other opcodes, more than 256 questions (Home Assistant's search for all the service types it knows puts up to 59 into one packet), more than 32 questions from a port other than 5353 (their answer would repeat them all), names with more than 16 compression pointers or 255 characters, and packets from outside the interface's subnet, except for the questions that a relay passes on (next paragraph). This keeps it from answering, and so reflecting traffic, to the internet. The socket uses `SO_REUSEADDR` (and `SO_REUSEPORT` outside Linux) so another mDNS process could share the port, joins `224.0.0.251` on the interface's address, and sends from it (`IP_MULTICAST_IF`, TTL 255).

**Home Assistant in another network.** A multicast relay can pass on a question without changing its sender, as `multicast-relay` and `udp-broadcast-relay-redux` do by default. Such a packet arrives for `224.0.0.251` and comes from port 5353. RFC 6762 section 11 counts everything that arrives for this address as local, whatever its sender is. Only a packet sent to the Echo's own address needs a sender on the subnet. The agent asks the kernel for the destination of each packet (`IP_PKTINFO`) and answers such a question only to the group, also when it asks for a unicast response. The relay carries the answer back. Each record still goes out at most once a second. Nothing is ever sent straight to an address outside the subnet, and a routed packet to the Echo's port gets no answer.

Two limits stay. A question from a port other than 5353, such as one from `dig`, gets no answer through such a relay. And the `A` record always holds the Echo's own address. If a router gives the Echo another address towards Home Assistant, the one in the record does not work there. Home Assistant can then replace an address typed by hand with it, for example when it restarts, and loses the Echo. Do not relay mDNS in such a network.

Why the agent refuses `--mdns` without a key: advertising a device on the network makes sense only when it is reachable there, and without a key it never is. It also refuses `--mdns` with a loopback `--listen` unless the responder itself is on loopback (the tests).

The `NSEC` record is sent only when somebody asks for something that `NAME.local` does not have. A browse, an `A` or `ANY` question and the announcements get the same records as without it. It never goes to a port other than 5353, where RFC 6762 section 6.7 wants the answer of an ordinary DNS server, and the agent stays silent there. The instance name has no `NSEC`: clients ask it for `SRV` and `TXT`, and it has both. The next domain name is written out in full, like every name in the agent's answers; the Avahi reflector copies this record as plain bytes, so a compression pointer would not survive it. An agent that serves IPv6 one day must change this record in the same step. systemd-resolved does not use the record and still waits for `AAAA` until its time limit ([finding](upstream.md)).

Not implemented: IPv6 (`AAAA` records, IPv6 multicast), probing and conflict resolution of the name (the default name comes from the factory MAC, so a clash means two agents with the same identity; for a name of your own see below), known-answer suppression, and goodbye packets on exit (after the agent stops, the `SRV` and `A` records expire after 120 s, while the `PTR` and `TXT` stay in caches for up to 4500 s; Home Assistant notices the stop through its API connection anyway). If the responder cannot bind its port, the API keeps running and the responder tries again every 30 s. It joins the group again every second while it has an address (an `EADDRINUSE` answer means it is still a member), so a `wlan0` that the driver deletes and creates again is joined again within a second. Multicast answers follow RFC 6762 section 6: an answer that holds a shared record (a `PTR`) waits a random 20–120 ms, and further questions arriving in that time are answered in the same packet; an answer of unique records only (`SRV`, `TXT`, `A`, `NSEC`) goes out at once; and no record is multicast again within 1 s of its last multicast on the interface (answers and additional records alike; a question whose answers are all held back gets no multicast answer). Unicast answers (legacy and those with the unicast-response bit) are not limited, as the RFC's rule covers multicast only. Announcements are never held back and reset the limiter: after a new address or a link that comes back, the first announcement goes out within the 1 s check, and the new `A` record is a different record anyway. A host on the subnet, or one behind such a relay, can therefore make the Echo multicast each record at most once a second. WallView uses the `mdns-sd` crate (with `flume`, `if-addrs`, `socket2` and a thread pool) for the same advert; OpenDot keeps its own small responder on `std` and the existing `libc` dependency, so the dependency tree and the audit notes above stay as they are.

**A name of your own must be unique.** With `--name-file` or `--name` the Echo can get a name that another computer on the network already uses. The agent does not notice this. If the other computer has IPv6, a Mac that gets the `NSEC` record of the Echo can believe for up to 120 s that the name has no IPv6 address.

## Checking against Home Assistant

One narrower check has been done, a manual address in the owner's Home Assistant on 21 December 2026 ([record](#manual-address-in-the-owners-home-assistant)). It used an older agent started by hand and did not install the service, use mDNS or test a restart or a network change. This full check is still not done. It needs an Echo running OpenDot with the installed service and a key, and a change in Jakub's Home Assistant. The numbered steps are for whoever does it.
1. The key, in one of two ways, with the Echo lock:
   - persistent, on an Echo that still has TECHO5: `tools/opendot-api-key.sh new …`, `… install …` under TECHO5, then start OpenDot (the trial procedure of `docs/buildroot.md`). Way back: delete `DATA/opendot/api.key` under TECHO5;
   - temporary, on an Echo that runs OpenDot without TECHO5 (the former USB bench, once the service is installed there): `tools/opendot-api-key.sh new …` on the Mac, then `… install-ram …` against the running OpenDot. Nothing is written to flash, `userdata` stays read-only, the watchdog keeps running unchanged. Way back: `ssh root@ECHO 'rm -f /etc/opendot/api.key && /etc/init.d/S60opendot-agent restart'`, or any restart of the Echo. Repeat `install-ram` after each restart for as long as the test runs;
2. On the Echo: `grep opendot-agent /var/log/messages` shows "starting with the key" and "advertising … over mDNS on wlan0"; `netstat -ltnu` shows `0.0.0.0:6053` and `0.0.0.0:5353`.
3. From the Mac: `dns-sd -B _esphomelib._tcp` lists `opendot-xxxxxx`, `dns-sd -L opendot-xxxxxx _esphomelib._tcp` shows port 6053 and the TXT with the `mac`, `dns-sd -G v4 opendot-xxxxxx.local` the address.
4. In Home Assistant: the ESPHome integration shows a discovered device named `opendot-xxxxxx`; adding it asks for the encryption key (`tools/opendot-api-key.sh show …`). A wrong key is refused with Home Assistant asking again. The device page shows manufacturer OpenDot, model Echo Dot (5th Gen), and the diagnostic Uptime sensor, which [rises every 60 s](#how-often-uptime-is-sent) in the first ten minutes after a start of the Echo and more rarely later.
5. Check reconnection in the isolated service and address-change tests below. After a service restart, Home Assistant should report the device unavailable and then reconnect. After an address change it can update the entry from a later announcement once the old connection has failed. Keep the physical access point and the recovery link up.
6. Without a key: remove it, restart OpenDot: nothing on the LAN (`nc -z ECHO 6053` fails, no mDNS), Home Assistant shows the device unavailable; `ssh -L 6053:127.0.0.1:6053 root@ECHO` still reaches it in plaintext.

What Home Assistant does with the announcements is from its source (the local checkout of 2026-12-15): `esphome/config_flow.py` `async_step_zeroconf` requires the `mac` TXT entry, takes the host name without `.local.` as the device name, sets `noise_required` when `api_encryption` is present, and updates the configured host only when the entry is not connected.

### Manual address in the owner's Home Assistant

On 21 December 2026 the former USB bench Echo ran an older static ARM64 agent for one manual check against the owner's Home Assistant Core 2026.12.3. The Echo had power only and ran kernel 6.12.120-echo64 from normal slot A with UBI read-only. The installed `S60opendot-agent` was absent. The agent had SHA-256 `77c6c29289e455ae04af04820c85328f0c80d724aebf3392b3ada159cfc35d1a` and is not the build at the current HEAD. It was started by hand in a private tmpfs with a fresh Noise key and listened on `wlan0` only. There was no `install-ram`, no mDNS and no hardware sensors, audio or voice. [First comment](https://github.com/bzumik1/opendot/issues/1#issuecomment-7906550662) · [Second comment](https://github.com/bzumik1/opendot/issues/1#issuecomment-7906643955)

The ESPHome config flow was given the address by hand. It accepted the encrypted connection and the device registry identity matched. The entry loaded and the uptime entity, the only one, advanced by 60 s in 60 s.

The agent was left running on purpose. A reboot removes the agent and its key, while the Home Assistant entry stays and would need reconfiguration.

This shows one encrypted session from the Echo's Wi-Fi to the owner's Home Assistant, with its identity and uptime entity. It does not verify installation of the service, discovery, a restart of the agent or a network change in that Home Assistant. The full check above stays open. The sensors, the voice satellite and the isolated Core runs on this page are separate and are not added to it.

## What Home Assistant sees

| Message | Answer |
|---|---|
| `HelloRequest` | API 1.12, server info `opendot-agent <version>`, node name |
| `AuthenticationRequest` | ignored, as current ESPHome firmware does; `uses_password` is false |
| `NoiseEncryptionSetKeyRequest` | ignored; the key comes only from the key file |
| `DeviceInfoRequest` | name and friendly name, MAC address (upper case, `AA:BB:…`), manufacturer `OpenDot`, model `Echo Dot (5th Gen)`, project `opendot.agent` at the agent version; `esphome_version` is empty because this is not ESPHome firmware; `api_encryption_supported` false |
| `ListEntitiesRequest` | one sensor (`--sensors` adds four sensors, three binary sensors and an event, `--diagnostics` four sensors and two binary sensors, `--ultrasound-presence` two binary sensors and a text sensor), then `ListEntitiesDoneResponse` |
| `SubscribeStatesRequest` | the sensor state at once, then [more and more rarely](#how-often-uptime-is-sent) |
| `PingRequest` | `PingResponse` |
| `DisconnectRequest` | `DisconnectResponse`, then close |
| voice assistant messages | ignored, and no voice feature is advertised, unless `--voice` is given ([voice-satellite.md](voice-satellite.md)) |
| anything else | ignored |

The sensor is **Uptime**: object id `uptime`, key `fnv1("uptime")` as ESPHome computes entity keys, unit `s`, device class `duration`, state class `total_increasing`, entity category diagnostic. Its value is the whole seconds of `/proc/uptime`; when that cannot be read the state is sent with `missing_state`, never as 0.

Home Assistant keys a config entry on the MAC address, so the identity comes from the factory Wi-Fi address that `wlan0` carries (PR #20), and stays the same across restarts and updates. If the interface or its address is missing, `serve` exits instead of inventing one.

### How often Uptime is sent

The value is sent at once on every new connection. The next one follows after a tenth of the uptime just sent, but never sooner than 60 s and never later than an hour:

| Uptime | Next value after |
|---|---|
| up to 10 minutes, or unknown | 60 s |
| 1 hour | 6 minutes |
| 5 hours | 30 minutes |
| 10 hours and more | 1 hour |

Every value is a new row in Home Assistant's recorder, because it always differs from the last one. A value every 60 s, as ESPHome sends it by default, makes 1,440 rows a day; this makes 24, and about 45 more in the first ten hours after a start. In exchange the number shown can be up to an hour old, so an automation that waits for an uptime can be up to an hour late. A restart is still visible at once, because it brings a new connection. The pings that keep the connection do not depend on this value.

Uptime is no sign of life every minute: an automation that watches whether it changes gives a false alarm on a healthy Echo. Use the state `unavailable` instead. Home Assistant's long-term sum of Uptime can lose up to an hour at each restart of the Echo, because the time since the last value is not counted.

### Sensors

`--sensors /sys` adds the three diagnostic sensors below, with state class `measurement`, and the room temperature, accelerometer and tap entities described in [sensors-ha-entities.md](sensors-ha-entities.md). For the three sensors the agent uses `thermal::Reader` and `light::read` of [`opendot-peripherals`](peripherals.md), which find the devices by `type` and `name`, never by number, and write nothing.

| Object id | Value |
|---|---|
| `cpu_temperature` | the hottest SoC sensor in °C, device class `temperature`. The [six readings](peripherals.md#cpu-temperature) must all be valid once detected. Older kernels provide only the zone maximum. |
| `light_channel_0_raw`, `light_channel_1_raw` | the raw counts of the TSL2540, without a unit or device class. **They are not lux**, and counts taken with another gain or integration time must not be compared |

- Each device has its own thread that reads it every 10 s; connections only look at the last sample, once a second. A read that is slow or hangs (the first light read after power-up takes about 0.8 s) holds up neither the other device nor voice.
- A state is sent after `SubscribeStatesRequest` and then only when it changes.
- A value is sent with `missing_state` when the device is absent or there twice, when a read fails, when the value or the light settings are not what the driver can give, when the sample is older than 30 s counted from the start of its read, and before the first sample. One light channel at 65535, the register limit, is missing on its own. Home Assistant shows these as "unknown"; "unavailable" means the connection is gone.
- Nothing is kept over a restart. A device that comes back, under any number, is found at the next sample.
- A change between reading and failing, and the light settings whenever they change, go to the log once.

**A light count of 0 is sent as 0.** Two passive snapshots of the bench Echo (6.12.120, 2026-12-19, 12.78 s apart) had both channels at 0 with `calibscale` 256 and 0.721 s, and the CPU zone at 33120 and 32984. That shows the files can be read, not that the sensor reacts to light: 0 can be darkness, the cover, or a sensor that measures nothing, and the agent cannot tell them apart.

`tools/ha-sensors-check.py AGENT` runs this against aioesphomeapi on a synthetic sysfs with the bench values: the metadata, repeated reading, invalid and limit values, removal and return under other numbers, both reads hanging during a paced voice run, going stale, recovery, an agent restart under `ReconnectLogic` with a sensor missing, and a new session.

#### Live readings on the former USB bench

On 19 December 2026 the default ARM64 agent from 0cffd28 ran temporarily in RAM under the [sensor supervisor](bench-supervise.md#temporary-sensor-check) from cf24321. The board stayed on kernel 6.12.120-echo64, normal slot A, boot sequence 7, with UBI read-only. [Start](https://github.com/bzumik1/opendot/issues/1#issuecomment-7876202726) · [Result and cleanup](https://github.com/bzumik1/opendot/issues/1#issuecomment-7876235801)

An isolated Home Assistant Core 2026.12.2 accepted the temporary device after rejecting a wrong Noise key. The registry showed uptime and the three diagnostic sensors. Four observations of Home Assistant state, 11 seconds apart, gave these values.

| Observation | CPU temperature (°C) | Visible raw | Infrared raw |
| --- | ---: | ---: | ---: |
| 1 | 32.713 | 0 | 0 |
| 2 | 32.713 | 0 | 0 |
| 3 | 32.442 | 0 | 0 |
| 4 | 32.306 | 0 | 0 |

The temperature changed during the session. Both light counts stayed at zero with calibscale 256 and integration time 721 ms. The transport distinguishes zero from a missing reading. This check cannot prove the light sensor reacts or distinguish the channels when their readings are equal. The 58 checks included repeated registry polls. The agent reports changes, so these observations do not imply four separate network messages per sensor.

The lab side uses `tools/ha-core-live-sensors.sh` from the repository root. It needs the local image pinned by `tools/ha-core-sensors-check.sh`. Supply a disposable lab Noise key as one base64 line on stdin. The script prints the private path for a separate operator to listen on before ESPHome connects. Forward each connection from that Unix socket to the supervised agent over a pinned SSH loopback forward. The operator must replace the listener for each connection, including after the wrong key test. No SSH key enters the container. The lab container has only loopback, an empty sysfs and a temporary HA configuration. The script does not connect to a board, manage the Echo lock or install anything by itself.

The same transport first ran against a Mac agent with copied sensor files. On the board, the operator checked both executable hashes and used a second pinned SSH session. After the test, HA unloaded and removed the entry. The verified child exited on TERM with status 0. Its supervisor reaped it, both processes and the listening socket disappeared, and the temporary files, key and Echo lock were removed. The boot ID and mounts stayed unchanged. This check did not use the owner's HA, audio, buttons or LEDs. A later check against the owner's Home Assistant used the uptime entity only ([record](#manual-address-in-the-owners-home-assistant)).

#### With a real Home Assistant Core

```sh
RUSTFLAGS="-C target-feature=+crt-static" cargo build --locked --target x86_64-unknown-linux-gnu
tools/ha-core-sensors-check.sh target/x86_64-unknown-linux-gnu/debug/opendot-agent [SNAPSHOT_DIR]
```

The script runs `tools/ha-core-sensors-check.py` in the official Home Assistant 2026.12.2 image. It never pulls the image, so the pinned digest has to be there already. Isolation is as in [voice-satellite.md](voice-satellite.md#real-home-assistant-core): no network except loopback (`--network none`, so no way out and no DNS), a read-only root file system, no capabilities, throwaway keys in a `tmpfs`. In addition an empty `tmpfs` covers `/sys`, so nothing in the container can read the host's. It runs at nice 19 on one CPU (the last one, or `CHECK_CPU`), takes about 5 minutes and is not part of CI because the image has 3.7 GB.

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
| one invalid sensor or loss of the six readings after detection | unknown until the full scan returns | unaffected |
| both devices removed, then back under other numbers | unknown, then the value | the same |
| one device's read hangs | unknown once the sample is older than 30 s; light goes on | the same the other way round |
| agent killed | unavailable | unavailable |
| agent back without a light sensor | the new value | unknown, then the new values once it appears |
| agent stopped with its connection open | unavailable after about 2 minutes, then only the new value | the same |
| entry disabled and enabled, Home Assistant restarted | only the new value | the same |

Every change of state is recorded, and distinct values in the three sensors show that none is swapped or repeated from before a reconnect. The registry entries keep their ids, so nothing is duplicated. Home Assistant is restarted as a new process on the same configuration.

- **A stopped agent is noticed late.** Home Assistant finds a silent connection by its own pings, which took about 2 minutes; until then it shows the last value, older than the 30 s the agent allows. The agent cannot change that while it does not run.
- The state machine has `33.1199989318848` for 33.12, because ESPHome sends a float32. The interface rounds it to the suggested decimals.

On 2026-12-20 the synthetic replay passed 75 checks before the Core restart and 39 afterwards. With a legacy maximum of 46.5 °C still present, Core showed 50.2 °C for the complete scan, unknown after a single sensor fault, 48.1 °C on recovery, unknown after removal of the attribute and 48.1 °C when it returned. Both light counts stayed at 5 and 3.

On 2026-12-21 both checks passed again with `--network none` and the empty `/sys`: the synthetic replay with 75 checks before the Core restart and 39 afterwards, and voice with sensors with 379 checks.

Result on 2026-12-19, x86-64 debug build: PASS with the snapshots (76 checks, then 34 after the restart of Home Assistant) and without them (75 and 34). As a control, three agents broken on purpose each failed the check: the channels swapped, 0 sent as missing, and no age limit.

Not covered: an Echo with its drivers and timing, a light sensor that reacts to light, Jakub's Home Assistant with the sensors, its web interface, mDNS, and a network with loss. Voice at the same time has its own check, below.

#### Voice and the sensors together in Home Assistant Core

```sh
RUSTFLAGS="-C target-feature=+crt-static" cargo build --locked -p opendot-agent --features simulated-voice-input --target x86_64-unknown-linux-gnu
tools/ha-core-voice-sensors-check.sh target/x86_64-unknown-linux-gnu/debug/opendot-agent
```

One agent has `--voice simulated-ul9` (the real clock, [voice-input.md](voice-input.md)) and `--sensors` on a synthetic sysfs, and one Home Assistant 2026.12.2 uses both over Noise. `tools/ha-core-voice-sensors-check.py` takes its steps and limits from `ha-core-input-check.py` and `ha-core-sensors-check.py` and adds no tolerance of its own. Image, isolation (`--network none`), throwaway keys and the empty `/sys` are as above. It takes about 4 minutes and 320 MiB, at nice 19 on one CPU: the one that was idle the most in the 5 s before, or `CHECK_CPU`.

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

A complete run starts and ends normally, and has exactly one STT call and exactly one call of Core's intent handler, for `HassGetCurrentTime`. The STT gets exactly the frames asked for, and every sample is the one the simulated microphones must give at that frame, without a gap or a repeat. That a read hangs is read from the kernel (both reader threads wait in the FIFO), not assumed. A run lost to a disabled entry or a killed agent is not complete; the handler calls it made are counted separately and printed. At the end the accepted starts equal the STT calls, the complete runs equal the handler calls that are not from a lost run, and the 11 registry entries, Voice notice and the three sensors among them, are the ones from the beginning. The check fails if a key or raw bytes reach a log.

**The check needs a CPU that is free in time.** The simulated microphones keep real time, so when the host holds the agent back for about 100 ms, the gate closes as `unsynced` and the run ends, as it should. This is not hidden or retried. The last lines say how long the agent's threads waited for the CPU and the longest wait. The number is the kernel's run-queue delay (`schedstat`) of each thread, read about every 100 ms, so a thread that waits for a lock or a read inside the agent does not add to it. It is an indication of the cause, not proof of it. A FAIL with `unsynced` and a longest wait of about 100 ms or more points to the host: repeat it on a quieter CPU. A FAIL with a short wait is not explained by the host and is treated as a real one.

Result on 2026-12-19, x86-64 debug build, on a host busy with other work: PASS with 371 checks in 5 of 6 runs of this version. In the sixth the agent's threads waited up to 115 ms for the CPU, the capture came 107 ms late and the gate closed as `unsynced`. Earlier versions without that measurement failed on a late capture once in 4 runs on the idlest CPU (514 ms late) and twice in 4 runs on the last CPU, which other jobs also used (up to 16 s late); there the cause is likely the same but was not measured. In the passing runs the newest sample at the STT was captured 256 to 288 ms before the press when the switch reports after 100 ms, and 122 to 130 ms before it when it reports after 250 ms.

On 2026-12-21 the check passed again with `--network none` and the empty `/sys`: 379 checks, 10 complete runs with one `HassGetCurrentTime` call each, 14 accepted starts with as many STT calls, no handler call in either of the two lost runs, and the 11 registry entries unchanged at each of 4 checks. The agent's threads waited 2.2 s in total for the CPU, at most 47 ms between two looks.

As a control, six agents broken on purpose failed, each where it should: both hung reads stop the connection, one read keeps the other from starting, no age limit, a start by itself after the release, one changed sample value, and the light channels swapped. So did a copy of the check that logged the key.

**A run cut by a lost connection may still become an intent.** When the entry is disabled during a run, Home Assistant treats the audio it has as a finished sentence; in some runs its one intent was handled, in others it was cancelled first. This is Home Assistant's behaviour, the same without sensors ([voice-satellite.md](voice-satellite.md)), so the check prints the number and does not judge it. Mute is different: the agent aborts the pipeline, and that ends the run without an intent only if the stop reaches Core. When it cannot, stock Core 2026.12.2 reached `intent-start` on a partial stream ([Mute when the cancellation cannot reach Core](voice-satellite.md#mute-when-the-cancellation-cannot-reach-core)). Reaching `intent-start` is not proof that a handler ran or that an action followed.

Not covered: an Echo, its drivers, microphones and switch, a real speech engine, a network with loss, several clients, and sensors read while the CPU is under the load of real audio processing.

## Reconnection

The agent is the server; Home Assistant reconnects. On the agent's side:
- after a disconnect, a closed socket or a timeout it keeps listening, and every new connection starts a fresh session;
- after 30 s without a byte from the client it sends a `PingRequest`, and after 90 s of silence it closes the connection, so a client that vanished with the network (no FIN, no RST) does not hold a slot;
- a client that takes no data for 10 s while the agent has something to send is closed;
- a restart of the agent drops the connection; aioesphomeapi's `ReconnectLogic`, which Home Assistant uses, reconnects with its backoff;
- with encryption every connection runs a fresh handshake with new ephemeral keys, so nothing of an earlier session is reused.

## The permanent satellite against Home Assistant Core

`sh tools/ha-core-check.sh AGENT satellite MODEL RECORDINGS`, with `AGENT` a static x86-64 build with `--features simulated-voice-input`, `MODEL` the wake word model and `RECORDINGS` the folder that `tools/wake-word-recordings.py` renders (`docs/voice-input.md`). It starts the agent as the service does (`--voice simulated-satellite --wake-word … --name-file …`) next to a real Home Assistant Core 2026.12.2 in a container with `--network none`, and runs `tools/ha-core-satellite-check.py` in it. The model and the recordings are mounted read-only and are never part of the repository. It takes about 5 minutes. The steps:
1. Without Home Assistant the agent opens its microphone, has the name from the name file, refuses a run and does not listen for the wake word: a spoken one starts nothing. Then the config flow refuses a wrong key and takes the right one, and the entry carries the name file's name.
2. Wake word runs with and without a pause, and an Action run: one STT call, one pipeline from `run-start` to `run-end`, the satellite idle and listening again.
3. Mute during a run (`press`, after 0 and after 100 ms): the STT gets no more than the agent had sent at the cut, a start, the Action button and a wake word spoken while muted start nothing, and after `release` (the microphone reopens by itself, about 1 s later) a wake run and an Action run work.
4. Unknown mute (`events`, `gap`, `xrun`, then a microphone that refuses to open twice) cuts the run and starts nothing until the microphone is open. With the profile `simulated-satellite:unverified`, a switch that cannot be verified never opens the input: a start and the Action button start nothing, there is no audio, no STT call and no run, and the API stays connected.
5. The answer stage. This build has no speaker, so the answer is reported as not played at once and a wake word cannot be spoken while the unit plays; this is not covered.
6. `fail`, `unplug`, `stall`, `xrun`, `gap` and `events` under a live API: the connection stays, Home Assistant never shows the satellite unavailable, the input opens again and a wake run works afterwards.
7. A real Core restart in the same process (`hass.async_stop`, then a second boot on the same configuration folder): the entry persists, the agent reconnects with no action, and a wake run and an Action run work. The same with the restart during an active run.
8. `SIGTERM` ends the agent with exit code 0 within 4 s, and neither key is in its log.

The simulator runs in real time and the input closes with `input: closed, clock` when a switch reading is 100 ms old. On a busy host that cuts a run and fails the check. It happened twice on 21 and 22 December 2026, both times at the first wake run after a mute, while other builds ran on the host. Three later scenarios run side by side during a build did not repeat it. A stall of the host is the likely cause, not a proven one.

The agent restarts its microphone with a backoff that doubles while a session lasts less than 60 s, so many failures in a row make the next reopen wait longer. The check starts a fresh agent before the step that depends on a quick reopen, and the soak injects a failure at most once in 70 s.

Not covered: audio captured between a Mute press and the cut (the check compares the STT's bytes with the frames the agent counted; `tools/ha-core-input-check.py` looks for sound recorded after the press), a wake word spoken while the input is refused (the simulator plays it only into an open input), mDNS discovery (a container with only `lo` has no second address; the address is given by hand, `tools/ha-core-service-check.sh` covers discovery), a speaker, and where in the audio a wake run starts (the log has no `input: started at frame` for wake runs, so `Content.locate` cannot be used).

`HA_SOAK_MINUTES=N sh tools/ha-core-check.sh AGENT satellite-soak MODEL RECORDINGS` (default 30 minutes) repeats it with a fixed random seed: wake and Action runs, mute presses in and outside runs, input failures, a reconnect of the client, and a Core restart every 10 minutes (every half of the run, if it is shorter than 20 minutes). About once a minute, between two events, it prints the agent's resident memory, open file descriptors and threads, and a summary at the end. It fails on a lost run, a wake word missed four times in a row, a miss rate above 10 %, audio while muted, more descriptors or threads at the end than at the start, and, once the run is longer than 3 minutes, memory that grows by more than 2 MB after the first 3 minutes.

Core 2026.12 treats an `http:` section from YAML as a trial and restarts itself after 5 minutes unless the user confirms it. Both checks confirm it after each start; before they did, a longer soak lost the client at that moment and never got it back, because nothing in the check starts Core again.

## Verification

What each layer covers, and what it does not:

| Layer | Runs | Covers |
|---|---|---|
| `cargo test` (CI `check`, host x86-64) | in-process server on `127.0.0.1:0`, raw TCP client, and a `snow` initiator for the encrypted tests | varints, framing, partial and oversized frames, field encoding, the entity key; a full session (hello, device info, entities, two state pushes, ping, disconnect) and two reconnects; disconnects for a message before the hello, a non-plaintext preamble, a silent client, a client that stops answering pings, and a client that drips an unfinished frame past the hello deadline; client slots released after use and after a failed thread spawn. Encrypted: the exact server hello, sessions with disconnect and reconnect, 4 clients completing handshakes in parallel while a fifth is turned away and a new one gets in after they leave; the reject frames for a wrong key, a plaintext client and an oversized handshake frame; a tampered data frame; a handshake that is not finished or not followed by a hello within the hello deadline; the key file parser and its file checks (mode, symbolic link, directory, missing file, another device), with the key absent from every message; a FIFO refused within a 2 s limit, both before opening and by the check after a non-blocking open, which fails without the fix; four clients without the key closed at the handshake deadline, then a new client served, and a client that proved the key keeping the longer hello deadline; LAN listen allowed only with a key. mDNS: the answers to a browse (`PTR` with `SRV`, `TXT`, `A` as additional records), to `SRV`, `TXT`, `A` and `ANY` questions, case-insensitive names, nothing for other names; the `NSEC` record byte by byte for `AAAA` and other types of the host name, alone and together with `A`, none for a legacy query or the instance name, and all six records of the longest name in one Ethernet frame; legacy unicast echoes the question with a 10 s TTL; responses, other opcodes, truncated packets at every length, compression loops, too many questions and dotted labels are ignored; compressed question names and the unicast-response bit; the subnet check; a responder on loopback announcing twice, answering, going silent when its network disappears, announcing again when it returns and again with the new address after renumbering; queries from another address are ignored (Linux only, it needs `127.0.0.2`); the rate limiter holds each record for 1 s and the shared-record delay stays within 20–120 ms; on a responder that takes the test client's port for 5353: a browse answered by multicast after at least 20 ms, a repeat and an `A` question within 1 s not answered, a browse and an `SRV` question aggregated into one packet, a unique answer sent at once (`NSEC` too, and not again within 1 s), and after renumbering an announcement within 1.5 s although the records were just sent; `getifaddrs` finds the loopback address; `--mdns` refused without a key, with a loopback-only API, and `--mdns-listen` without `--mdns` |
| `tools/test-agent-service.sh`, CI `check` | `sh` (dash on the runner, also run under BusyBox 1.36 `ash` and macOS `sh`), a fake agent | the supervisor waits for `address-set`; without a key the agent gets loopback only and no mDNS; with a key file, and with a broken key link, it gets the encrypted network mode, never plaintext on the network; `TERM` stops the agent and removes the PID file; a crashing agent is restarted after 1 s, then 2 s; a key that appears is used at the next start; 26 stops done the way `S60opendot-agent` does them (`opendot-agent-supervise stop`), at 13 points from right after the start to 1.2 s in, with a running and with a crashing agent (so also during the backoff), each end the supervisor within 5 s, leave no agent behind and remove both PID files. The key tool: a new key is mode `0600`, MAC plus 44 base64 characters, not printed, never overwritten, refused inside the repository and for group or all-zero MACs; two keys differ; `show` prints only the key and refuses mode `0644`; `install` (through a fake `ssh` that runs the remote script locally) writes `0600` in a `0700` folder, the key is not in the remote command, a different `wlan0` address, an unsafe data path and a host that looks like an `ssh` option are refused; `install-ram` writes `0600` into the RAM overlay, restarts the service and checks it, without the key in the remote command, reports a key that is stored but not activated as a failure when the restart or the check fails, without printing the key, and refuses a root that is not an overlay, an overlay whose upper layer is not stage 1's, an `/etc` on another file system and another device's key |
| `tools/test-agent-init.sh`, CI `check` | `sh` (dash, BusyBox `ash`) on Linux, the real `S60opendot-agent` and supervisor with a fake agent | `restart` and `reload` return the failure of `stop`, with `SUPERVISE=/bin/false` and with an agent that ignores `TERM`; 8 starts and 4 restarts at once leave one supervisor and one agent; `start` refuses a service that is stopping; stale PID files (another process, a free number, text, `-1`, `0`, empty) neither stop the service from starting nor get a signal sent; the agent of a killed supervisor is ended by `stop`, `start` and `restart`; a supervisor that cannot run fails the start |
| `tools/ha-core-service-check.sh STATIC_AGENT`, by hand (about 13 minutes, not in CI) | the real Home Assistant Core 2026.12.2 and, in a second container, the real `S60opendot-agent`, supervisor, key tool and agent with `syslogd`; the two have `--network none` and share only an isolated virtual veth pair (`192.0.2.0/24`) that the test creates with `NET_ADMIN` inside the containers, so neither reaches the host, its processes or another network. They do share one PID namespace, which the veth setup needs, and a control socket on an anonymous Docker volume. On exit the script removes both containers by their exact IDs and then the volume, a best effort that needs `timeout` | without a key and with 8 unusable key files nothing answers outside loopback and nothing is announced; `install-ram` activates a key, Home Assistant discovers the agent over mDNS, refuses a wrong key and takes the right one; the uptime sensor is the only entity, no voice feature, no hardware device open; a plaintext client gets no session; `restart`, `reload`, a lost link and a new address; 5 stops at once and 30 `TERM`s to the supervisor and the agent within 5 s; `install-ram` with an agent that does not stop, a service that does not start and a port another process holds (a listening socket with `SO_REUSEADDR`, shown to be exclusive by a rival bind with `SO_REUSEADDR` that must fail with `EADDRINUSE`); Home Assistant asks for a changed key; nothing left after `stop`, no key in the system log |
| `tools/sim-network-change.py`, CI `home-assistant-api` | the agent in a private network namespace (`unshare --net`, or `docker run --network none --cap-add NET_ADMIN`) on a `dummy` interface with TEST-NET-1 addresses (`192.0.2.0/24`) and a random key. The script brings `lo` up first: `unshare --net` leaves it down, Docker does not, and Linux carries packets from a host to its own address over `lo` | the `S60opendot-agent` command line (`--listen 0.0.0.0:6053 --encryption-key-file … --mdns IFACE`): two announcements at start; the host name and the service (with `mac` and `api_encryption`) resolve; the API answers with the device identity; then, without restarting the agent: a new DHCP address (old one removed), the link down (no answers) and up again, the lease lost and a third address; each time two announcements with the current address and the API reachable on it; one start in the log, the key not in it |
| `tools/ha-api-check.py`, CI `home-assistant-api` | host x86-64 debug build, aioesphomeapi 46.35.1 | plaintext: `status` still works; a non-loopback `--listen` is refused; two full sessions (device info, entity list, subscribed state with real uptime); an encrypted client does not connect; `ReconnectLogic` reconnecting after the agent is killed and restarted. Encrypted, with a random key written to a fresh `0600` file in a temporary directory that is removed afterwards: a missing, group-readable, other-device and short key file each stop the agent with exit 1 and without printing the key; two full sessions with `expected_name` and `expected_mac` set as Home Assistant does; a wrong key fails as `InvalidEncryptionKeyAPIError`; a plaintext client fails as `RequiresEncryptionAPIError`; 4 clients at once, a fifth turned away, then a new session; four raw connections that send only the client hello hold every slot, are closed at the 5 s handshake deadline, and a session follows; `ReconnectLogic` across an agent restart; neither key appears anywhere in the agent's log |
| the same script, CI `linux` matrix | release `armv7-unknown-linux-musleabihf` and `aarch64-unknown-linux-musl` under `qemu-arm` / `qemu-aarch64` user mode (`--runner`) | the same checks on the binaries the image ships, ARM code generation and the ARM crypto code paths included |

`tools/ha-api-check.py` also checks mDNS: `--mdns` refused without a key and for a loopback-only API; a responder on loopback whose legacy unicast answers `zeroconf`'s own parser (`DNSIncoming`, the library Home Assistant uses) reads as one `PTR` to the instance, an `SRV` with the API port and `NAME.local.`, an `A` record, and a `TXT` whose `mac`, `api_encryption` and `friendly_name` are what Home Assistant's ESPHome flow reads; then a full encrypted session.

Everything runs on loopback or on a dummy interface in a private network namespace; no test listens on a real LAN. QEMU user mode runs the ARM binary on the runner's kernel: `/proc/uptime`, sockets and `getrandom` are the runner's, and neither the Echo board, its kernel nor `/sys/class/net/wlan0` are emulated, so the identity is always given with `--mac`. Reading the MAC from an interface was checked by hand in Docker (`--interface eth0`, and `serve` exiting 1 when `wlan0` is missing).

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

Results on 2026-12-19 for the service, the key tool and mDNS (no Echo, no Home Assistant, synthetic MACs and addresses, random keys; Linux runs in containers of a local Colima VM, aarch64, 2 CPUs):

| What | Where | Result |
|---|---|---|
| `cargo test` | macOS arm64 | 33 passed (`queries_from_other_networks_are_ignored` returns early: macOS has no `127.0.0.2`) |
| `cargo test` | test binary for `aarch64-unknown-linux-musl` in `alpine:3.21` | 33 passed in each of 30 full runs; `api::tests::noise_session_reconnect_and_concurrency` alone 0 failures in 150 runs, and 0 in 150 with four busy loops loading both CPUs; `unauthenticated_sessions_end_at_the_handshake_deadline` 0 in 60 under load. Before the fix that test failed 11 of 40 and 20 of 40 under load, at `f127b31` as well. The cause was in the test, not the agent: the agent keeps a client's slot until that connection's thread reads the close and drops its guard, as described above, while the test connected four new clients right after dropping one (and slept a fixed 200 ms after dropping four), so the fourth was sometimes turned away, which the agent's log showed as `rejected, 4 clients already connected` just before the old connection closed. The test now reads the server's slot counter, asserts exactly 1, 4 and 4 slots taken while clients hold them, and waits for 0 with a 2 s bound that fails the test if a slot is never freed |
| `S60opendot-agent` with the real agent and aioesphomeapi 46.35.1 `ReconnectLogic` | `python:3.13-slim` with BusyBox 1.36 as `sh`, `ip`, `ps`, `logger` and `syslogd`, a dummy `wlan0` with a synthetic MAC, a random key, release `aarch64-unknown-linux-musl`; 3 runs | `start`, an encrypted session; renumbering `192.0.2.10` to `192.0.2.20` answered on the new address by the same agent process; `restart` noticed by the client, which reconnects to exactly one new agent; after `stop` no supervisor, agent or `logger` left and both PID files gone; the agent's output in `/var/log/messages`. Each run passed |
| `cargo clippy --all-targets -D warnings` | macOS and `--target aarch64-unknown-linux-musl` | clean |
| `tools/test-agent-service.sh` | macOS `sh`; `busybox:1.36` (`ash`), 6 runs; `ubuntu:24.04` (`dash`), 2 runs | 46 checks passed in each run |
| `S60opendot-agent` `start`, `start` again, `restart` with a key, `stop` | `busybox:1.36` with `syslogd`, a fake agent, the files at their image paths | waits for `address-set`; "already running"; the key mode after restart; nothing left after `stop`; every line in `/var/log/messages` |
| `tools/sim-network-change.py` | `python:3.13-slim`, `--network none --cap-add NET_ADMIN`, BusyBox `ip`, release `aarch64-unknown-linux-musl`; a fresh container for each run, since the script leaves its dummy interface behind for the namespace to take away | 16 checks passed in each of 6 runs |
| `tools/ha-api-check.py`, all of it | `python:3.13-slim`, a fresh venv with aioesphomeapi 46.35.1 (zeroconf 0.154.1), release `aarch64-unknown-linux-musl`, `--expect-uptime` | PASS, 108 checks, in each of 4 runs |
| `logger`, `syslogd`, `S01syslogd`, `usleep` in the image | the `opendot-cannoli` artifact of the `Image` workflow for `f127b31` (SHA-256 checked), unpacked with `unsquashfs`; Buildroot 2026.02.3's `package/busybox/busybox.config` and `busybox.mk` | `/usr/bin/logger`, `/sbin/syslogd`, `/sbin/klogd` and `/bin/usleep` link to BusyBox, `S01syslogd` and `S02klogd` are installed, `/var/log` is a link to the tmpfs `/tmp`; the default BusyBox configuration (the defconfig sets no other) has `CONFIG_LOGGER`, `CONFIG_SYSLOGD`, `CONFIG_FEATURE_ROTATE_LOGFILE` and `CONFIG_FEATURE_FANCY_SLEEP` (fractional `sleep`, used by `opendot-agent-supervise stop`) |

The armv7 binary was built but not run (no `qemu-arm` locally; the CI `linux` job runs it). The release binaries grew by about 27 KiB with mDNS: 519 840 bytes (armv7) and 515 864 bytes (aarch64).

`tools/ha-core-service-check.sh` on 2026-12-19, x86-64 debug build, one CPU: PASS, 126 checks, in one full run. Home Assistant noticed a lost link after 130 to 145 s and was back within about 1 s of its return; the stops took 0.11 s and 0.62 s. It needs a static x86-64 agent, built as in [voice-satellite.md](voice-satellite.md); `HA_IMAGE` selects another image and `HA_PULL=never` keeps Docker from downloading one. Docker's internal bridge did not carry the multicast here, hence the veth pair.

`tools/ha-core-service-check.sh` on 2026-12-21, a fresh full run with the pinned stock Home Assistant Core 2026.12.2 image and the static x86-64 agent of `f2e31cb` (SHA-256 `23593d436c1e76653f3c0002875b79123d834a645fc77e1865ec0fa7b99228b8`), passed with 127 checks, exit code 0, in 420 s. Both containers and the volume were removed afterwards. An earlier version of the script failed after 109 checks on a port left in `TIME_WAIT`.

The voice satellite ([voice-satellite.md](voice-satellite.md)) and the [sensors](#with-a-real-home-assistant-core) are tested with a real Home Assistant Core in a container, the config flow and the entities included. On 21 December 2026 an older static agent started by hand on the former USB bench Echo was also accepted by the owner's Home Assistant through a manual address, with the uptime entity only ([record](#manual-address-in-the-owners-home-assistant)). Not tested: that Home Assistant with mDNS discovery, a restart of the agent or a change of network (the procedure is in [Checking against Home Assistant](#checking-against-home-assistant)), the installed service on an Echo (multicast on `wlan0`, the service in the Buildroot image, stage 1 copying the key), a real LAN with other mDNS hosts, the image build with these files (no local Buildroot build; the `Image` workflow runs it), the two new CI steps (not yet run on GitHub), `install-ram` against a real OpenDot (that `/proc/mounts` shows stage 1's `upperdir` as checked), the Wi-Fi recovery service of the parallel branch itself (the simulation reproduces what it does to `wlan0`: link down and up, a new or lost lease; it does not run its script), and handshake cost on the Echo's CPU. One known difference from ESPHome firmware: a plaintext agent closes the connection of an encrypted client without ESPHome's plaintext error frame, so aioesphomeapi reports a closed connection instead of `EncryptionPlaintextAPIError`; the connection fails either way.
