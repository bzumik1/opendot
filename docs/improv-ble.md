# Wi-Fi from Home Assistant over Bluetooth (Improv via BLE)

Status: [Improv via BLE](https://www.home-assistant.io/integrations/improv_ble/) has a tested Rust ATT/GATT implementation and button state machine. The image has no provisioning service.

On 20 December 2026 a [read-only check of the bench](https://github.com/bzumik1/opendot/issues/1#issuecomment-7888849449) found `hci0` bound to `btmtksdio`, with both Bluetooth rfkill flags clear. Neither `bluetoothd` nor `opendot-improv` was installed on the command path or running. The check did not change radio power or test advertising, GATT or a connection. The [combined build](audio.md#combined-build-through-patch-0016) enables `CONFIG_BT_LE` and `CONFIG_BT_MTKSDIO` and omits BlueZ. It has not booted on this bench.

## Two separate steps

Getting an Echo into Home Assistant is two steps with different secrets, owners and failure modes. They stay separate:

| | First Wi-Fi handover | ESPHome Noise pairing |
|---|---|---|
| Secret | the Wi-Fi SSID and passphrase | the device's 32-byte API key |
| Transport | Improv over BLE GATT, no encryption of its own | ESPHome native API over TCP, Noise `NNpsk0` |
| Home Assistant side | the `improv_ble` integration | the `esphome` integration |
| Device side | a future Improv service | `opendot-agent serve` with `--encryption-key-file` ([home-assistant.md](home-assistant.md)) |
| Today | offline protocol only | the key is generated on a trusted machine and installed into `userdata` under TECHO5, or for a test into RAM on a running OpenDot (`tools/opendot-api-key.sh install`, `install-ram`) |

A successful Wi-Fi handover does not pair the device. Without a key the agent listens on loopback only and sends no mDNS, so Home Assistant does not discover it; the key is provisioned on its own path. The reverse also holds: losing or changing Wi-Fi never touches the key, and a key problem never opens Improv.

Improv carries the Wi-Fi passphrase in plaintext over the air (it has no encryption layer; a nearby BLE sniffer during the window sees it). That is why the window is short, opened only by hand, and used only for the Wi-Fi handover; the Noise key never goes over Improv.

## Rules for the window

- **Opened only by a physical action on the Echo**: a 5–15 s press and release of Action. Never at boot, never because Wi-Fi is missing or lost, never from the network or from Home Assistant. Losing Wi-Fi is handled by `S41wifi`, `wpa_supplicant` and the Wi-Fi recovery service in this tree, not by Improv.
- **Limited in time**: BLE advertising and the GATT service exist only while the window is open, at most 5 minutes; it closes after a success, after the time runs out or on a second long press. Bluetooth goes back to off (or to whatever it did before).
- **Authorization by the button**: the Improv state starts at `AUTHORIZATION_REQUIRED` (0x01). A short press within the window moves it to `AUTHORIZED` (0x02) for 60 s, with one attempt at a time; Home Assistant's flow waits for that and tells the user to press the button.
- **The working network survives a failure**: the new credentials are tried at runtime, next to the current ones, and written only after they worked (below). A wrong passphrase, an access point out of reach, or a power cut during the attempt leaves the previous Wi-Fi settings in place.

## Protocol core

[Session](../peripherals/src/improv.rs) takes evdev events and monotonic time since boot. A complete Action press and release of at most one second authorizes an open window. Repeats do nothing. Another tap during authorization cannot extend it. An in-flight attempt can finish after the authorization expires, but never at or beyond its own 45 s deadline or the five-minute window. A second long press, lost events, duplicate presses or a backwards clock close the session. A release after the window expires cannot reopen it.

The [packet reader](../peripherals/src/improv/packet.rs) accepts one complete Wi-Fi settings write. It checks the payload size, wrapping byte sum and both length-prefixed strings. The initial policy accepts UTF-8 without control characters, SSIDs of 1–32 bytes and passphrases of 8–63 bytes. Open networks, binary SSIDs and raw 64-digit PSKs are outside this policy. The settings borrow the request bytes and have no debug formatter. Neither the session nor the attempt token stores credentials.

The Linux adapter must poll even when idle, close on input failure, pass complete ATT packets from a single peer to the GATT connection, and stop advertising on closure. Polling alone cannot undo a network change. The network worker must check the attempt token before persistence, cancel and restore on expiry or closure, report a connection error on timeout, and signal success only after durable storage. A stale completion cannot finish a later attempt. The caller must deliver the final state and empty URL result before tearing down the connection.

Run `cargo test --locked -p opendot-peripherals --lib --test improv`. The [session tests](../peripherals/tests/improv.rs) use a synthetic request generated with the Home Assistant dependency `py-improv-ble-client` 2.0.1. Its protocol module decoded the six-byte service data and the three-byte empty result. The host and ARM64 user-mode QEMU tests exercise no radio, live credentials or persistent storage.

## Planned provisioning attempt

1. Improv `Send Wi-Fi settings` (RPC 0x01) arrives while `AUTHORIZED`; state `PROVISIONING` (0x03).
2. Hold the Wi-Fi recovery service for the attempt, so it does not reassociate or restart `wpa_supplicant` underneath it (see the [recovery hold](wifi-recovery.md)).
3. Through `wpa_cli` on `/run/wpa_supplicant`: `add_network`, set `ssid` and `psk`, `select_network` the new entry; wait up to 45 s for `wpa_state=COMPLETED` and a DHCP lease on `wlan0`. Keep the local services alive throughout the attempt. The [committed-boot watchdog](wifi-recovery.md) tolerates an external network outage while they remain healthy.
4. On failure: `remove_network` the new entry, `enable_network all` and `reassociate`, release the hold, answer error `UNABLE_TO_CONNECT` (0x03) and go back to `AUTHORIZED` until the window or the authorization ends. Nothing was written.
5. On success: write the new network block into OpenDot's persistent Wi-Fi settings (write `.new`, `fsync`, rename, keep the old file as `.prev`), release the hold, state `PROVISIONED` (0x04), and answer the RPC with an empty URL list (or a URL to a status page once there is one). The agent needs no restart: it listens on the wildcard address and its mDNS follows the new address (when it has a key).

## What Home Assistant does

From the `improv_ble` integration (Home Assistant core, checked in the local checkout of 2026-12-15): it discovers the device by the Improv service UUID `00467768-6228-2272-4663-277478268000` or the service-data UUID `0x4677`, reads the capabilities (bit 0: identify), asks for authorization when the state is `AUTHORIZATION_REQUIRED`, sends the credentials, and after `PROVISIONED` waits 10 s (`PROVISIONING_TIMEOUT`) for an ESPHome zeroconf discovery whose Bluetooth address matches, to chain into the ESPHome flow. The ESPHome flow computes that address from the Wi-Fi MAC as the last byte + 2 (`wifi_mac_to_bluetooth_mac` in aioesphomeapi, the ESP32 layout). The Echo's Bluetooth address comes from its own IDME field and is very likely not the Wi-Fi address + 2, so the chaining will not happen: Improv ends with "provisioned", and the ESPHome discovery appears on its own once the device has a key and is on the network. This is acceptable and matches the separation above.

## Interfaces for the implementation

| Piece | Contract |
|---|---|
| Button input | a key event from the Echo's buttons (`/dev/input/event*`): long press opens or closes the window, short press authorizes. Owned by one small input service; nothing else opens the window |
| `opendot-improv` (new service) | started by the input service with the window length; runs the BLE peripheral and the Improv GATT service (state `…8001`, error `…8002`, RPC command `…8003`, RPC result `…8004`, capabilities `…8005` under the service UUID above), and the service-data advertisement; exits when the window closes |
| `opendot-wifi-try` (credentials on a private pipe, never in argv) | the attempt of steps 2–5; exit 0 connected and persisted, 3 unable to connect with the old network restored, 1 any other error; never prints the passphrase |
| Persistent Wi-Fi settings | a file OpenDot owns, read by stage 1 before TECHO5's (`/data/opendot/wpa_supplicant.conf` next to `/data/opendot/api.key`) |
| Agent | unchanged: the Wi-Fi handover is invisible to it apart from the address change, which it already follows |

## What is missing

- **First boot.** Stage 1 currently resets before starting userspace if there is no Wi-Fi configuration or no authorized SSH key. A first-time BLE flow needs a separate reviewed startup path that preserves recovery.
- **Writable persistent storage.** OpenDot mounts `userdata` read-only in stage 1 and writes nothing to flash (`docs/buildroot.md`), so it cannot keep new Wi-Fi settings. This is the blocker: a writable OpenDot volume or a careful read-write `userdata` mount, with its own risk review.
- **Buttons.** The [bench](peripherals.md) reports Action as code 138. The input owner still needs to arbitrate between voice and provisioning so a long press cannot also start Assist.
- **Bluetooth.** The `btmtksdio` driver and its firmware load in stage 1, but there is no Bluetooth stack in the image: BlueZ (`bluetoothd`, D-Bus) as WallView uses it through `bluer`, or a small HCI/GATT peripheral in Rust. Size, the Echo's Bluetooth address and coexistence with Wi-Fi on the MT7663 are unmeasured.
- **Coordination with Wi-Fi recovery.** The recovery service already honours `/run/wifi/recover-hold`. The provisioning service still needs to coordinate with any operation already in progress and release the hold on failure.
- **Key pairing without SSH.** A later step could let the device accept a key only inside the same kind of window (button, time limit, once); today the key comes only from the key file, and the agent ignores `NoiseEncryptionSetKeyRequest`.

## ATT transport core

The [GATT connection](../peripherals/src/improv/gatt.rs) owns the only mutable borrow of a session for one connected ATT bearer. Bind it to one peer for the lifetime of that socket. Drop it on disconnect, input failure or transport error. A new peer then needs a new physical gesture. Drive timers with monotonic time even when there is no traffic. Drain the returned PDUs in order before closing on an empty state. A worker must return its original attempt token and recheck it before any persistent change.

The legacy advertisement uses all 31 bytes for flags, the complete 128-bit service UUID and six bytes of Improv service data under UUID 0x4677. The scan response carries the complete local name. Capabilities are zero. The initial ATT MTU is 23 bytes and the local maximum is 247 bytes. The Wi-Fi characteristic accepts a write request or consecutive prepare writes from offset zero followed by execute. A complete command is at most 100 bytes. The prepare response echoes its data to the same peer as required by ATT. Treat both inbound and outbound buffers as sensitive and keep them out of logs. Cancellation, authorization expiry and disconnect discard queued bytes. The session owns no credentials after the synchronous start callback returns.

Run `cargo test --locked -p opendot-peripherals --lib --test improv --test gatt` to exercise these paths with synthetic PDUs. The Linux socket adapter below still needs controller setup and shutdown and a worker for Wi-Fi trials.

## Linux ATT listener

[Server](../peripherals/src/improv/linux.rs) binds a nonblocking Linux L2CAP sequenced-packet listener on fixed ATT CID 4 only for an open session. Supply the selected controller’s public address in Linux byte order. The service owner must apply the advertising state returned by the server, remove the advertisement when that state disappears and restore the previous controller settings on every exit. The listener is dropped on accepting a peer. A fresh window is required after disconnection.

Call `step` with a monotonic clock, process input loss before network work and keep stepping while idle. Each step reads at most one packet. The receive buffer has an extra byte so an oversized packet cannot become a valid truncated request. A socket error, short send or stalled writer ends the session. A pending trial must restore the previous network on drop unless persistence succeeded. Its start and readiness operations must be nonblocking. The adapter checks for a hangup again after readiness and checks the attempt deadline immediately before beginning persistence. Once the worker starts the durable commit, expiry or a lost notification cannot undo that commit. The controller must verify the resulting network independently if it misses the reply.

The socket tests use Linux `AF_UNIX` sequenced-packet pairs and a simulated trial. They cover packet boundaries, disconnection during readiness, input loss, expiry and storage failure. They do not measure controller behavior or write Wi-Fi settings. No installed program starts the listener.

The voice-input workflow also boots the [listener probe](../tools/improv-probe/listen.rs) in an isolated ARM64 guest. Run `sh tools/improv-probe/run.sh` after the workflow's sysroot and kernel steps with the same `ALOOP_IMAGE`. Linux 6.12.120 with `CONFIG_BT=y` and `CONFIG_BT_LE=y` accepted three ATT binds on a synthetic address with no controller present. The guest exercised nonblocking accept without a peer, authorization expiry and closure on window timeout, lost input or a second long press. Each closure returned the descriptor count to baseline. A successful bind alone gives no evidence that a controller exists or can advertise.
