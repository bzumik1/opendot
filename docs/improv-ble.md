# Wi-Fi from Home Assistant over Bluetooth (Improv via BLE)

Status: [Improv via BLE](https://www.home-assistant.io/integrations/improv_ble/) has a Rust ATT/GATT implementation, a button state machine and an optional standalone service. The shipping image does not include that service.

On 20 December 2026 a [read-only check of the bench](https://github.com/bzumik1/opendot/issues/1#issuecomment-7888849449) found `hci0` bound to `btmtksdio`, with both Bluetooth rfkill flags clear. Neither `bluetoothd` nor `opendot-improv` was installed on the command path or running. The check did not change radio power or test advertising, GATT or a connection. The [combined build](audio.md#combined-build-through-patch-0016) enables `CONFIG_BT_LE` and `CONFIG_BT_MTKSDIO` and omits BlueZ. It has not booted on this bench.

## Two separate steps

Getting an Echo into Home Assistant is two steps with different secrets, owners and failure modes. They stay separate:

| | First Wi-Fi handover | ESPHome Noise pairing |
|---|---|---|
| Secret | the Wi-Fi SSID and passphrase | the device's 32-byte API key |
| Transport | Improv over BLE GATT, no encryption of its own | ESPHome native API over TCP, Noise `NNpsk0` |
| Home Assistant side | the `improv_ble` integration | the `esphome` integration |
| Device side | optional standalone service or UL9 button worker | `opendot-agent serve` with `--encryption-key-file` ([home-assistant.md](home-assistant.md)) |
| Today | ARM64 guest with virtual BLE and RAM-backed profile storage | the key is generated on a trusted machine and installed into `userdata` under TECHO5, or for a test into RAM on a running OpenDot (`tools/opendot-api-key.sh install`, `install-ram`) |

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

## Provisioning attempt

1. Improv `Send Wi-Fi settings` (RPC 0x01) arrives while `AUTHORIZED`; state `PROVISIONING` (0x03).
2. Acquire the [recovery lock](wifi-recovery.md) before changing any network. Keep it through persistence or restoration.
3. Through private datagrams to `/run/wpa_supplicant/wlan0`: `add_network`, set `ssid` and `psk`, `select_network` the new entry; wait up to 45 s for `wpa_state=COMPLETED` and a DHCP lease on `wlan0`. Keep the local services alive throughout the attempt. The [committed-boot watchdog](wifi-recovery.md) tolerates an external network outage while they remain healthy.
4. On failure before publication: `remove_network` the new entry, restore the previous selection and enabled profiles and request reassociation if any were enabled, release the hold, answer error `UNABLE_TO_CONNECT` (0x03) and go back to `AUTHORIZED` until the window or the authorization ends. Nothing was written.
5. On success: write the new network block into OpenDot's persistent Wi-Fi settings (write `.new`, `fsync`, rename, keep the old file as `.prev`), release the hold, state `PROVISIONED` (0x04), and answer the RPC with an empty URL list (or a URL to a status page once there is one). The agent needs no restart: it listens on the wildcard address and its mDNS follows the new address (when it has a key).

## What Home Assistant does

From the `improv_ble` integration (Home Assistant core, checked in the local checkout of 2026-12-15): it discovers the device by the Improv service UUID `00467768-6228-2272-4663-277478268000` or the service-data UUID `0x4677`, reads the capabilities (bit 0: identify), asks for authorization when the state is `AUTHORIZATION_REQUIRED`, sends the credentials, and after `PROVISIONED` waits 10 s (`PROVISIONING_TIMEOUT`) for an ESPHome zeroconf discovery whose Bluetooth address matches, to chain into the ESPHome flow. The ESPHome flow computes that address from the Wi-Fi MAC as the last byte + 2 (`wifi_mac_to_bluetooth_mac` in aioesphomeapi, the ESP32 layout). The Echo's Bluetooth address comes from its own IDME field and is very likely not the Wi-Fi address + 2, so the chaining will not happen: Improv ends with "provisioned", and the ESPHome discovery appears on its own once the device has a key and is on the network. This is acceptable and matches the separation above.

## Interfaces for the implementation

| Piece | Contract |
|---|---|
| Button input | a key event from the Echo's buttons (`/dev/input/event*`): long press opens or closes the window, short press authorizes. Owned by one small input service; nothing else opens the window |
| [`opendot-improv`](../peripherals/src/improv_service.rs) | Owns the button reader and drives one BLE controller during the window. Returns to waiting for the next physical gesture after the window closes. |
| [WifiTrial](../peripherals/src/improv/wifi.rs) | Takes credentials in memory and requires a storage callback. Only a successful callback cancels restoration. The `saved_trial` factory supplies the callback with the `improv-store` feature. The optional service calls it during an authorized trial. |
| Persistent Wi-Fi settings | a file OpenDot owns, preferred at boot when valid (`/data/opendot/wpa_supplicant.conf` next to `/data/opendot/api.key`) |
| Agent | The boot helper imports the saved profile. The running server follows address changes. |

## What is missing

- **First boot.** Stage 1 currently resets before starting userspace if there is no Wi-Fi configuration or no authorized SSH key. A first-time BLE flow needs a separate reviewed startup path that preserves recovery.
- **Writable persistent storage.** OpenDot mounts `userdata` read-only in stage 1 and writes nothing to flash (`docs/buildroot.md`), so it cannot keep new Wi-Fi settings. This is the blocker: a writable OpenDot volume or a careful read-write `userdata` mount, with its own risk review.
- **Buttons.** The [bench](peripherals.md) reports Action as code 138. The simulated panel uses the same Session to reserve long presses and all taps inside the window for Improv. It cannot start a radio or write settings. The [Linux input reader](../peripherals/src/input.rs) now supports per-event monotonic times. The ARM64 guest checks the routing decision with queued events on both simulated panels. The optional [UL9 agent](voice-input.md#dedicated-ul9-agent) now consumes both decisions on a separate thread. Physical admission still requires verified microphone timing and polarity.
- **Bluetooth.** The Rust library now drives Linux management and ATT sockets. The optional UL9 worker requires exactly one controller and requests it only after the opening gesture. Advertising, phone connections and coexistence with Wi-Fi on the MT7663 remain unmeasured.
- **Network worker.** The worker selects a temporary profile, checks association and DHCP, and restores the original selection on cancellation. Publication and recovery are tested in isolation. The optional UL9 worker supplies the saved trial callback. The shipping image does not start it.
- **Key pairing without SSH.** A later step could let the device accept a key only inside the same kind of window (button, time limit, once); today the key comes only from the key file, and the agent ignores `NoiseEncryptionSetKeyRequest`.

## Standalone provisioning

Set `OPENDOT_IMPROV=1` for the optional image. The [S43 script](../buildroot/board/cannoli/S43opendot-improv) checks the exact slot, normal boot reason and zero trial flag in the device tree. It skips startup if the store check fails, including on the current read-only system. A running service waits for the physical gesture before using Bluetooth. No change to stage 1 or flash access is included.

Use `/etc/init.d/S43opendot-improv` with `start`, `status`, `restart` or `stop`. Status checks the process executable, arguments and readiness after opening the buttons. Stop requests cooperative shutdown through a private RAM file and waits up to five seconds before reporting failure. The script never signals a saved PID. It does not respawn a failed worker.

Build with `cargo build --locked --release -p opendot-peripherals --features improv-store --bin opendot-improv`. Running the binary without arguments discovers the panel and waits for Action. It never opens a microphone or starts Assist. Both button owners take the same advisory lock on the evdev node. Other read-only diagnostics can still observe events. The service checks that the private store is on writable userdata before opening the input. Both owners repeat this check before advertising. Neither mounts storage.

If the binary is present at `/usr/bin/opendot-improv` and the normal configuration is absent, [S41wifi](../buildroot/board/cannoli/rootfs-overlay/etc/init.d/S41wifi) invokes `--prepare-empty`. The helper creates only a private runtime supplicant configuration without networks and takes the recovery lock during preparation. It refuses to overwrite an existing runtime file or ignore a saved, staged or previous profile. DHCP starts without waiting for association so a later trial can request a lease. An interrupted preparation that leaves a file in RAM prevents a second preparation until the runtime state is cleared. Installing this binary alone does not start the service or change the stage 1 boot requirements.

The ARM64 lab uses RAM-backed UBIFS, a virtual input device and the real service executable. With synthetic boot properties it checks both slots, duplicate starts, restart, stop and refusal of missing, malformed or non-normal handoffs. It checks empty preparation, refusal of a second owner, a long gesture without a Bluetooth controller, SIGTERM and device removal. The isolated supplicant lab separately starts with no networks and checks cancellation and commit. Neither lab tests physical Bluetooth, obtains a real wireless lease or changes a physical Echo.

## Linux button owner

The `ul9-improv` feature includes the writer and the [button thread](../agent/src/live_voice/buttons.rs). It depends on admission to the encrypted UL9 agent, including a provisioned key and verified hardware. The standalone service above does not depend on voice admission or an API key.

[Buttons](../peripherals/src/improv/buttons.rs) reads one nonblocking evdev descriptor with monotonic timestamps. Poll it until it reports a decision. A short tap can request Assist only with a known open mute switch. The caller must still check the live microphone gate and voice session. A missing switch transition after a Mute press blocks Action, including when a held Mute key is recovered from an overflow snapshot.

On a Window decision, call `serve_window` immediately with the selected controller and a shutdown check. This opt-in `improv-store` loop takes over the same reader, waits at most 20 ms between idle steps and supplies `saved_trial` to the radio. It can block during controller setup, trial cleanup or persistence. It must run outside the capture thread. The optional S43 service waits for a physical gesture.

The whole input batch is checked before accepting a Wi-Fi request or persisting a ready trial. A lost or incomplete report, timestamps in the future or going backwards, an edge older than 250 ms, or multiple Action gestures in one batch close the window. An overlapping Mute transition cancels the gesture. The 250 ms limit is a conservative initial choice pending measurements under load. Gesture duration and authorization expiry use the kernel edge times. A tap begun before authorization expires cannot renew it after expiry.

## ATT transport core

The [GATT connection](../peripherals/src/improv/gatt.rs) owns the only mutable borrow of a session for one connected ATT bearer. Bind it to one peer for the lifetime of that socket. Drop it on disconnect, input failure or transport error. A new peer then needs a new physical gesture. Drive timers with monotonic time even when there is no traffic. Drain the returned PDUs in order before closing on an empty state. A worker must return its original attempt token and recheck it before any persistent change.

The legacy advertisement uses all 31 bytes for flags, the complete 128-bit service UUID and six bytes of Improv service data under UUID 0x4677. The scan response carries the complete local name. Capabilities are zero. The initial ATT MTU is 23 bytes and the local maximum is 247 bytes. The Wi-Fi characteristic accepts a write request or consecutive prepare writes from offset zero followed by execute. A complete command is at most 100 bytes. The prepare response echoes its data to the same peer as required by ATT. Treat both inbound and outbound buffers as sensitive and keep them out of logs. Cancellation, authorization expiry and disconnect discard queued bytes. The session owns no credentials after the synchronous start callback returns.

Run `cargo test --locked -p opendot-peripherals --lib --test improv --test gatt` to exercise these paths with synthetic PDUs. Linux Wi-Fi trials run on a worker thread.

## Linux ATT listener

[Server](../peripherals/src/improv/linux.rs) binds a nonblocking Linux L2CAP sequenced-packet listener on fixed ATT CID 4 only for an open session. Supply the selected controller’s public address in Linux byte order. The service owner must apply the advertising state returned by the server, remove the advertisement when that state disappears and restore the previous controller settings on every exit. The listener is dropped on accepting a peer. A fresh window is required after disconnection.

Call `step` with a monotonic clock and the complete batch of timestamped events, including an empty slice while idle. Input loss takes priority over network work. Each step reads at most one packet. The receive buffer has an extra byte so an oversized packet cannot become a valid truncated request. A socket error, short send or stalled writer ends the session. A pending trial must restore the previous network on drop unless persistence succeeded. The worker handles association and DHCP. The final readiness check repeats STATUS with 200 ms timeouts for send and receive. Cancellation joins the worker and waits for cleanup. The adapter checks for a hangup again after readiness and checks the attempt deadline immediately before beginning persistence. Once the worker starts the durable commit, expiry or a lost notification cannot undo that commit. The controller must verify the resulting network independently if it misses the reply.

The socket tests use Linux `AF_UNIX` sequenced-packet pairs and a simulated trial. They cover packet boundaries, disconnection during readiness, input loss, expiry and storage failure. They do not measure controller behavior or write Wi-Fi settings. The default image has no listener.

The voice-input workflow also boots the [listener probe](../tools/improv-probe/listen.rs) in an isolated ARM64 guest. Run `sh tools/improv-probe/run.sh` after the workflow's sysroot and kernel steps with the same `ALOOP_IMAGE`. Linux 6.12.120 with `CONFIG_BT=y` and `CONFIG_BT_LE=y` accepted three ATT binds on a synthetic address with no controller present. The guest exercised nonblocking accept without a peer, authorization expiry and closure on window timeout, lost input or a second long press. Each closure returned the descriptor count to baseline. A successful bind alone gives no evidence that a controller exists or can advertise.

## Linux advertising

[Radio](../peripherals/src/improv/radio.rs) checks the physical window before opening a [management socket](../peripherals/src/improv/mgmt.rs). Each command has a two-second reply deadline. An idle controller must have a public address, LE support, connectable advertising, room for both payloads and no existing advertisement. If needed, the guard enables LE on a powered-down dual-mode controller and turns on power. A powered controller with LE disabled is refused. ATT binds before the first advertisement. The guard stops advertising when the server accepts a connection and restores the settings it changed on normal closure.

Use a dedicated controller with no competing Bluetooth manager. Linux MGMT offers no atomic reservation of advertising instance numbers. The checks reject visible conflicts but cannot distinguish another process replacing the same instance between commands. Before removal, the guard checks the controller address and visible instance list. It only requests removal of instance 1. An identity change or conflicting advertisement stops cleanup to avoid changing another owner’s state. Explicit closure reports errors. Drop retries cleanup on a best-effort basis. Process death can leave power or LE enabled.

Each advertisement requests at most 60 seconds to avoid the [Linux 6.12.120 extended advertising duration overflow](upstream.md). With more time left the guard renews after 45 seconds. Changes of authorization state update the payload against the original deadline. The timeout is rounded down to whole seconds and a remaining fraction under one second cannot generate an unlimited request. The session stops accepting work at its absolute deadline. Actual over-the-air shutdown timing depends on the controller and the event loop.

The isolated ARM64 guest first reads the controller list over Linux management, confirms it is empty and verifies that opening a radio window fails without leaking descriptors. With the optional BlueZ `btvirt` fixture, the same guest then starts one virtual LE controller through VHCI. The [probe](../tools/improv-probe/btvirt.rs) observes exactly one controller and advertising instance 1 through Linux management. It checks that instance 1 is still registered after authorization and timed renewal. Across three windows, expiry, lost input and explicit close each remove the instance, restore the original controller settings and release the probe's descriptors.

Reproduce from the repository root on Linux after the [voice-input workflow's](../.github/workflows/voice-input.yml) ARM64 sysroot and kernel setup, with the same `ALOOP_IMAGE` exported. The [guest kernel](../tools/player-loop/ci/kernel.sh) uses Linux 6.12.120 with `CONFIG_BT=y`, `CONFIG_BT_LE=y` and `CONFIG_BT_HCIVHCI=y`. BlueZ 5.79 also needs AF_ALG hash and skcipher support (`CONFIG_CRYPTO_USER_API_HASH=y` and `CONFIG_CRYPTO_USER_API_SKCIPHER=y`) with AES, ECB and CMAC enabled.

```sh
env -u IMPROV_BTVIRT sh tools/improv-probe/run.sh
curl --fail --location --retry 3 --proto '=https' -o target/bluez-5.79.tar.xz \
  https://www.kernel.org/pub/linux/bluetooth/bluez-5.79.tar.xz
bash tools/improv-probe/btvirt.sh target/bluez-5.79.tar.xz
IMPROV_BTVIRT="$PWD/target/aloop-ci/btvirt-tools/btvirt" sh tools/improv-probe/run.sh
```

The build script verifies the archive against its pinned SHA-256 before extraction. CI runs the standalone guest with `IMPROV_BTVIRT` unset first and checks the baseline report through `IMPROV-PASS`. It then runs a separate guest with BlueZ `btvirt` enabled and requires the same baseline followed by `IMPROV-BTVIRT`, `IMPROV-INTEROP`, `IMPROV-GATT`, `IMPROV-WIFI` and `IMPROV-PERSIST` before guest power-down.

One of 42 enabled mock-readiness runs failed after `IMPROV-BTVIRT` and before `IMPROV-INTEROP`. The original failure log is unavailable. The next 40 runs passed. Phase diagnostics were added, and a failed controller listing now fails the probe. The cause remains unknown.

In three earlier ordinary full-trial prototype runs, one received `PROVISIONED` without `RESULT` and two passed. The cause of the missing result remains open. The integrated probe passed one baseline run and two enabled runs. Those passes do not establish that the failure is resolved.

**Receiver diagnostic (20 December 2026), separate from the counts above.** A patched copy of the [ATT client](../tools/improv-probe/btvirt/pair/gatt.rs) of the two-controller probe traced its receiving socket. After the radio closed, it drained the socket until closure, then kept reading for 300 ms to catch late data. One run of trial 1 was followed by a loop over trials 2–12 that stopped at the first miss. In trials 1–11 the initial drain received both final notifications, the 4-byte `PROVISIONED` state and the 6-byte `RESULT`, and nothing arrived late. In trial 12 the initial drain received only the 4-byte state, and the probe failed its final-notification check. The receiver then read `EAGAIN` 132 times, from about 1.2 ms until the end of the 300 ms window, and received no late data. This is the same symptom as the earlier prototype run, but nothing shows that the cause is the same.

Read it with these limits:

- The loop stopped at its first miss, so 11 complete runs before one miss are not a rate, and no failure rate can be estimated from them.
- The trials ran on mixed source snapshots. Trial 1 ran at `a4c7290` with uncommitted changes. Trials 2–6 ran at `f2e31cb` with a clean working tree. Trials 7–12 ran at `f2e31cb` with different uncommitted changes. Whether those differences touch this path was not examined.
- The traced client is an uncommitted patch of the probe. It adds a poll call to every read and the 300 ms observation, so it is not the committed probe.
- The result shows that no `RESULT` reached the receiver within that window. It does not show whether the sender omitted it or the virtual controller dropped it. No definitive cause is established.
- The logs are local scratch files and are not part of the repository. The run is simulated and says nothing about a physical controller.

**Sender and receiver diagnostic (20 December 2026), separate from the counts above, from the receiver diagnostic and from the paired runs below.** A loop of fresh boots of the isolated ARM64 guest ran the [two-controller probe](../tools/improv-probe/btvirt/pair.rs) from pristine `c6196e5` plus a private patch that records counts only. For the final-notification send, the patch records how many messages the sender generated and attempted, each message's length, the `send` return value and `errno`. The [receiver](../tools/improv-probe/btvirt/pair/gatt.rs) prints only the number and lengths of the PDUs that its normal drain collected after the radio closed, with no observation window after the peer closes. The patch also stops the guest launcher from pulling its image. A boot counted as a pass only with exit status 0, no `IMPROV-FAIL` and exactly two received PDUs of 4 and 6 bytes. The loop stopped at the first boot that did not pass, or after 20 boots.

- Boots 1 to 15 passed through `IMPROV-PERSIST`. In each, the sender entered the final-notification send once, generated and attempted two messages, and `send` returned 4 and 6 with `errno` 0. The receiver drained two PDUs of 4 and 6 bytes.
- Boot 16 reached `IMPROV-BTVIRT` and failed the final-notification assertion before `IMPROV-INTEROP`. The sender record was the same as in the passing boots: two messages generated and attempted, `send` returned 4 and 6, `errno` 0. After the radio closed, the receiver's normal drain, which runs until the peer closes, saw one PDU of 4 bytes.

Read it with these limits:

- The loop stopped at its first miss, so 15 passes before one miss are not a rate, and no failure rate can be estimated from them.
- The sender's `send` returns show that the local socket accepted both messages. They do not show transmission or delivery. The single 4-byte PDU has the length of the state notification, but its content cannot be proven from sanitized counts.
- The record cannot tell whether the second message was never transmitted, was dropped by the virtual controller or arrived after the drain ended. Unlike the 300 ms receiver diagnostic, this drain has no later window, so a late arrival is neither shown nor excluded. The result cannot be localized beyond local send acceptance and receiver observation.
- The loop has no run without the instrumentation, so there is no baseline for it. The result cannot say whether the patch changes timing or the chance of a miss.
- The result is not evidence about the 300 ms observation, a hold or grace variant or a physical controller. It is simulated, and the shipping radio guard is unchanged. No production fix was made or is implied.
- The sanitized logs, the pristine archive and the patch are local scratch files and are not part of the repository. The SHA-256 values of the 16 boot logs and the summary matched the recorded values when this entry was written.

**Paired delivery-hold runs (20 December 2026), separate from the counts and from the diagnostics above.** Thirty pairs of the two-controller probe ran in the ARM64 guest, each run a fresh boot, at `f2e31cb` plus an uncommitted experimental patch to the radio guard. The patch delays closing the connection and powering the controller off by up to 200 ms after the final notifications. One arm kept the configured 200 ms delay and the other set it to zero. Both arms used the same patched receiver, which records every notification until the peer closes and notes whether the closure appeared in the same drain as the second notification or only after it. The arm order alternated by pair.

- Both arms received the exact ordered pair, the 4-byte `PROVISIONED` state and then the 6-byte `RESULT`, in 30 of 30 runs. All 60 runs passed the shared checks through `IMPROV-PERSIST`, and each run's outcome line agrees with its sanitized log. The earlier miss did not recur in either arm.
- Separate observation, not a measure of loss. With a zero delay, the receiver saw the peer closure in the same drain as the second notification in 30 of 30 runs, and the controller was already powered off at the power sample. With the 200 ms delay, the closure came only after both notifications in 30 of 30 runs, and the controller was still powered at that sample. The sample was taken just after the drain that completed the pair, so it does not mark the time of transmission.
- The configured delay is 200 ms. The measured hold is a separate figure: 240 to 256 ms in the 30 runs with the delay, from the first observation of settling through completion of the restore. The zero-delay arm recorded 0 ms.
- Neither arm lost a notification, so the runs show no reduction in loss. With 30 of 30 in each arm, the 95 % Wilson interval for success is 88.6 to 100 %, assuming independent trials. It is a statistical interval, not a hard limit on the failure rate.
- Neither arm is stock `f2e31cb`: the zero arm keeps the patched code path with the delay set to zero, and both use the patched receiver. The runs make no claim about stock behavior or a final production design. The shipping radio guard has no such hold, and none was added.
- The run is simulated with two virtual controllers on a host whose one-minute load average at the start of a run was 0.8 to 4.1. The behavior of a real MT7663 is unknown. The raw logs were not retained. The sanitized logs are retained as local scratch files and are not part of the repository.

The [two-controller probe](../tools/improv-probe/btvirt/pair.rs) uses one VHCI LE controller for OpenDot and the other to scan and connect. It observes the advertised Improv UUID, OpenDot name and authorization states 1, 2 and 1, then checks that the advertisement disappears. The [ATT client](../tools/improv-probe/btvirt/pair/gatt.rs) discovers three services and five Improv characteristics, checks reads and subscribes to state, error and result notifications. It observes refusal before authorization, authorization after a tap, and provisioning after an authorized write. It receives provisioned state and the empty URL result before disconnect. The probe checks controller settings and descriptor cleanup. Physical MT7663 behavior, wireless association, DHCP exchanges and Home Assistant interoperability remain unverified by this run.

The [Linux regression test](../peripherals/src/improv/linux/tests.rs) sends a duplicate Wi-Fi command while a trial is pending. The server acknowledges the ATT write and reports the Improv error while preserving the original trial. When ready, that trial persists once and sends the final state and result. A separate unit test injects a storage failure, checks restoration and a return to `AUTHORIZED` with `UNABLE_TO_CONNECT`, then retries on the same ATT connection. The retry persists once and sends `PROVISIONED` and the empty result before disconnecting.

Three more [socket tests](../peripherals/src/improv/linux/tests.rs) cover the final notifications at the moment of persistence, using nonblocking `AF_UNIX` sequenced-packet pairs. The first marks the trial ready, fills the server's send queue until `send` reports `WouldBlock` and steps. The commit runs once and is not restored. Neither final notification is queued, so the step returns `WouldBlock`, the server closes the socket and the connected peer reads every queued filler message before it sees end of stream. The second marks the trial ready and fills the queue in the same way, then lets the peer read one filler message first, once with 247-byte fillers and once with 1-byte fillers. That can leave room for none, one or both final notifications. The third marks the trial ready and drops the peer's end inside the persist call. The commit stays recorded, the step returns `BrokenPipe` and nothing is restored.

These tests assert invariants and not counts. The fillers are identical, so the tests show that they arrive unchanged and in the expected number but not the order of individual fillers. The final notifications differ, so after a partial drain the peer receives a prefix of the 4-byte `PROVISIONED` state and the 6-byte `RESULT`, in that order, and that prefix can hold none, one or both of them. A step that returns without an error and without a further server has delivered the whole pair, and a step that returns `WouldBlock` has delivered fewer than two notifications. In every case the commit ran once and none was restored. In the first two tests the connected peer sees end of stream. In the third the peer is gone, so it sees nothing. The counts below are measurements and are not asserted. On the HP with Linux 6.18.9 on x86_64, 15 native runs and 15 runs under `qemu-aarch64`, which passes socket calls to the host kernel, gave the same numbers every time. A full queue held 167 messages of 247 bytes or 278 messages of 1 byte. After one filler was read, one of the two final notifications fit and the other was refused, so the step returned `WouldBlock` with one notification delivered. The default send buffer, `net.core.wmem_default`, was 212992 bytes there. Another kernel or buffer setting can give other counts and another split of the final pair, and the tests accept any split.

These tests use no Bluetooth socket, no VHCI controller and no radio. They show how the server reacts to a refused or broken send and that the commit survives it. They do not explain the VHCI miss in boot 16 of the sender and receiver diagnostic, where `send` returned 4 and 6 with `errno` 0 and the receiver's drain saw one 4-byte PDU, because a send accepted by the local socket never reaches the `WouldBlock` or `BrokenPipe` paths covered here. The socket counts above come from the host kernel and say nothing about VHCI. Whether the second notification was not transmitted, was dropped by the virtual controller or arrived after the drain remains open.

## DHCP evidence

The [lease guard](../peripherals/src/improv/lease.rs) holds the same nonblocking file lock as the recovery supervisor. Acquire it before changing the network. A manual hold or unfinished link restoration prevents acquisition. The guard opens a pidfd for the existing `udhcpc` and checks its name and PID file. The [Buildroot hook](../buildroot/board/cannoli/rootfs-overlay/usr/share/udhcpc/default.script.d/90-opendot-improv) records events only while the private trial directory exists in RAM. Each `bound` or `renew` records the DHCP client PID, the start tick of its default script and the assigned IPv4 address. Other events on wlan0 clear that evidence.

Call `renew` once with the temporary network ID and a fresh supplicant status. Keep polling `ready` with new statuses. On the first later centisecond it sends SIGUSR1 through the pidfd. The delay keeps a fast reply distinguishable from an earlier script started in the same tick. This uses the Linux ARM64 proc clock of 100 ticks per second. A positive result requires a script started after the association check, the same running client, the selected network in COMPLETED state, the matching address and an up default gateway route on wlan0. This does not establish that the gateway answers or that Home Assistant is reachable.

The isolated ARM64 guest signals a stand-in DHCP client and executes the real hook via a stand-in default script. It checks PID ownership, address, deconfiguration and refusal without a route. Unit tests cover matching and stale receipts with synthetic routes. No network is configured in these tests.

## Isolated profile restoration

Run `ALOOP_IMAGE=<lab-image> sh tools/improv-probe/wpa.sh <wpa_supplicant-2.11.tar.gz>` on Linux with the image built from `bootctl-ubi/lab/ci.Dockerfile`. The script verifies the archive and builds the none driver. In a separate network namespace with loopback only, three trials select a temporary profile and drop it. The fixture checks the enabled and disabled profiles, unchanged configuration and socket cleanup. It cannot exercise wireless association or DHCP.

The worker expects exclusive control and at most 16 original profiles. It requests RECONFIGURE if normal restoration fails. A pending [recovery marker](wifi-recovery.md#provisioning-and-recovery) lets the supervisor retry after a failed reload or abrupt process death. The fixture kills a fourth trial with SIGKILL and runs the recovery script against the real supplicant with simulated process metadata. It checks the recovered profiles and pending DHCP renewal. After persistence the worker rechecks the disabled profiles against its snapshot and removes them from memory. It requires the selected network to be the only remaining current profile. A failed cleanup leaves a reload request for the supervisor.

## Profile storage

The Linux feature `improv-store` provides [Store](../peripherals/src/improv/store.rs). The caller supplies an existing, exclusively managed 0700 directory on a filesystem with flock, atomic replacement and file and directory fsync. The directory is pinned through procfs. Each profile is a private 0600 regular file with one link. The store rejects a replaced directory, symlinks, extra hard links and unsafe permissions.

The file contains one WPA2 network with a hexadecimal SSID and a derived PSK. The PSK uses the WPA2 PBKDF2-HMAC-SHA1 parameters through `ring`. This avoids quoting differences between the control socket and the file parser. Treat all three files as credentials. The PSK grants access to the network. The SHA-256 comment detects accidental corruption and provides no authentication.

A save syncs and verifies `wpa_supplicant.conf.new` before each rename, then syncs the directory. It preserves the last valid active profile in `wpa_supplicant.conf.prev` before publishing `wpa_supplicant.conf`. Loading ignores the staging file and checks the exact format and digest. Missing or corrupt active content permits fallback to the previous profile. An unsafe active file fails closed. After a directory sync error the renamed file may already be visible. Recheck the selected profile before deciding whether to restore a live connection.

Run `cargo test --locked -p opendot-peripherals --features improv-store` on Linux. The isolated supplicant fixture also exits the writer immediately before and after each of the two renames. A fresh reader checks the selected bytes, Python independently derives the expected PSK and a fresh supplicant lists the selected network. These process exits on tmpfs exercise visibility of completed renames. Physical power loss and NAND durability remain unverified. The installed agent only enables the reader.

## Reading a profile at boot

After verifying the selected system and mounting userdata read-only, stage 1 prepares the existing TECHO5, Fire OS or image configuration. If an OpenDot profile exists, PID 1 invokes the selected system's static `opendot-agent stage1-wifi`. The command takes no options, uses fixed paths and exits without starting a server. It reads `/mnt/data/opendot` with the same validation as the writer. It preserves a single uppercase two-letter country setting from the initial configuration and atomically renames a 0600 file into the RAM overlay at `/newroot/etc/wpa_supplicant/wpa_supplicant.conf`.

If the active profile is missing or damaged, the reader tries the previous generation. Unsafe metadata, an unavailable reader, ambiguous country settings or no usable saved generation leave the initial configuration in place. Stage 1 still resets if no configuration or SSH key is available. This fallback covers file validation. A valid profile whose network is unreachable does not automatically select a different network. No step writes userdata.

The rootfs binding tests take `WIFI_AGENT` pointing to a native agent build and exercise both slots, fallback, permissions, country handling and unchanged stored profiles. The ARM64 Improv guest runs the production import and S41wifi configuration functions against read-only UBIFS backed by mtdram, then checks the recovery script against escaped and mismatched SSIDs. These tests use synthetic profiles and no radio.

## Publishing a successful trial

With `improv-store` enabled, [saved_trial](../peripherals/src/improv/wifi.rs) checks the mount ID of the locked profile directory before changing the network. The mount must be the root of `ubi0:userdata` at `/data`, with both the mount and UBIFS writable. No code in this path mounts or remounts it. The shipping image does not provide that writable mount.

With the recovery lock held, the [publisher](../peripherals/src/improv/store/publication.rs) renames `improv-restore` to `improv-publish` before updating the profile. It checks the active file against the intended bytes, updates the copies in `/etc/wpa_supplicant` and `/run/wifi` and checks the active file again. It then changes the marker back to `improv-restore` until the selection cleanup finishes. While publication is pending, the supervisor must reconcile the RAM copies before asking the supplicant to reload. A failed or missing BLE reply after a rename can coincide with a committed profile. Check the resulting connection before starting another trial.

The [isolated supplicant test](../tools/improv-probe/wpa.sh) uses the none driver and tmpfs. With and without an initial profile, it exits before the stored update, after that update, between the RAM copies and after both copies. It also checks uninterrupted publication. Recovery preserves the initial profile or empty configuration before the update and loads the new profile after it, reconciling both RAM copies when a profile exists. The test checks only the empty pending DHCP renewal marker. It exercises internal publication after checking that public trial preflight refuses tmpfs.

The ARM64 guest sets up a 16 MiB RAM MTD device with no physical flash attached. It creates a dynamic UBI volume, saves two profiles, checks the previous generation, unmounts and mounts read-only. It verifies the new profile and refusal of a writable trial there, then remounts for the stage 1 test. This is a clean remount test. It does not simulate loss of power during a NAND operation.

The [guest script](../tools/improv-probe/init) configures a dummy `wlan0` with a static test address and seeds the boot and runtime Wi-Fi configurations from the existing profile. The [ATT probe](../tools/improv-probe/btvirt/pair/gatt.rs) passes synthetic credentials to the production `wifi::saved_trial`, which persists through `Store::save_wifi` on writable RAM-backed UBIFS. A [synthetic supplicant](../tools/improv-probe/btvirt/pair/gatt/supplicant.rs) answers the control-socket commands and supplies association status. The stand-in DHCP client responds to the renewal signal by invoking the real lease hook through a stand-in script. The fixture supplies the address and route directly, so the trial exercises lease validation without a DHCP exchange or wireless association.

After the lease hook records a receipt, the probe withholds the default route for three additional `STATUS` replies reporting completed association. It checks that the BLE state remains `PROVISIONING` and that the stored and published profiles remain unchanged. After installing the route, it checks that the trial saves once, preserves the former active bytes in `.prev`, publishes both Wi-Fi configuration copies and delivers `PROVISIONED` and the empty result before disconnecting.

Before reporting `IMPROV-WIFI`, the guest checks cleanup of the trial markers and temporary network setup, runs lease deconfiguration, removes the dummy interface and remounts UBIFS read-only. It verifies that writes fail, then runs the production stage 1 import and S41wifi configuration functions. Those checks verify the new SSID, retained country, private file modes and rejection of a mismatched runtime SSID before `IMPROV-PERSIST`. The boot import runs inside the same guest session.
