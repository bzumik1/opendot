# Wi-Fi from Home Assistant over Bluetooth (Improv via BLE)

Status: [Improv via BLE](https://www.home-assistant.io/integrations/improv_ble/) has a Rust ATT/GATT implementation, a button state machine and two builds of an optional standalone service: `opendot-improv` in `peripherals/` and the separately packaged [`opendot-improv-ble`](#the-opendot-improv-ble-package). The shipping image includes neither. Everything here is checked offline or in a guest. No phone or Home Assistant has provisioned a physical Echo with it, and [what still needs the bench](#verified-offline-and-still-open) is listed below.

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
3. Through private datagrams to `/run/wpa_supplicant/wlan0`: `add_network`, set `ssid` and `psk`, `select_network` the new entry; wait up to 45 s for `wpa_state=COMPLETED` and a DHCP lease on `wlan0`. If the network is not seen for 8 s, set `scan_ssid=1` and select the entry again, so that a hidden network is found; only then does the Echo send the typed name in its searches. Keep the local services alive throughout the attempt. The [committed-boot watchdog](wifi-recovery.md) tolerates an external network outage while they remain healthy.
4. On failure before publication: `remove_network` the new entry, restore the previous selection and enabled profiles and request reassociation if any were enabled, release the hold, answer error `UNABLE_TO_CONNECT` (0x03) and go back to `AUTHORIZED` until the window or the authorization ends. Nothing was written.
5. On success: write the new network block into OpenDot's persistent Wi-Fi settings (write `.new`, `fsync`, rename, keep the old file as `.prev`), release the hold, state `PROVISIONED` (0x04), and answer the RPC with an empty URL list (or a URL to a status page once there is one). The agent needs no restart: it listens on the wildcard address and its mDNS follows the new address (when it has a key).

## What Home Assistant does

From the `improv_ble` integration (Home Assistant core, checked in the local checkout of 2026-12-15), it discovers the device by the Improv service UUID `00467768-6228-2272-4663-277478268000` or the service-data UUID `0x4677`, reads the capabilities (bit 0 is identify), asks for authorization when the state is `AUTHORIZATION_REQUIRED` and sends the credentials.

The library call that sends the credentials succeeds only when the RPC result of the Wi-Fi settings command arrives. The `PROVISIONED` state notification alone does not complete it. This was read on 21 December 2026 from `py-improv-ble-client` 2.0.1 in the pinned Home Assistant Core 2026.12.2 image.

In the mock run below, the flow waited up to 10 s (`PROVISIONING_TIMEOUT`) for an ESPHome zeroconf discovery whose Bluetooth address matches, but only after the result had arrived. That wait is meant to chain into the ESPHome flow.

The ESPHome flow computes that address from the Wi-Fi MAC as the last byte + 2 (`wifi_mac_to_bluetooth_mac` in aioesphomeapi, the ESP32 layout). The Echo's Bluetooth address comes from its own IDME field and is very likely not the Wi-Fi address + 2, so chaining is not expected. The flow would then end as provisioned after the wait, with the status URL if the result carried one. The ESPHome discovery appears on its own once the device has a key and is on the network. This is acceptable and matches the separation above.

**Mock check of this flow (21 December 2026).** The real `improv_ble` integration and its configuration flow ran in Home Assistant Core 2026.12.2 with `py-improv-ble-client` 2.0.1 from the pinned image. Mocks replaced the BLE transport, which is the connection function and the GATT client, and two Home Assistant Bluetooth helpers, which are the callback registration and the match-history clearing. The flow was started from a synthetic Bluetooth discovery record and the Bluetooth integration itself was not loaded.

The library's 90 s idle disconnect delay ran at 0.5 s and the flow's 10 s chaining wait at 1 s. No radio, Echo or Wi-Fi was involved, so the run says nothing about real timing or about how the Echo behaves. Each case below ran once.

The library restarts its idle timer on connect, on every command and read and on every notification. Each idle disconnect in the first case below therefore came 0.5 s after the last notification of its connection.

- **State without result.** The library waited for the idle timeout, disconnected, reconnected and sent the credentials again. After three connections and three writes the flow ended as `cannot_connect`.
- **State, then an immediate disconnect by the peer.** Every reconnect sent the credentials again. After three connections and three writes the flow ended as `cannot_connect`.
- **State and result, then an immediate disconnect by the peer.** The result was enough. There was one connection and one write, and the flow chained into an ESPHome flow that a synthetic zeroconf record started 0.3 s after the credentials.
- **State, a disconnect by the peer and every reconnect refused.** There were three connection attempts and one write, and the flow ended as `cannot_connect`.

The library sends the credentials again only after a reconnect succeeds, and each further attempt used a new connection. The retry on the same ATT connection in the [Linux regression test](../peripherals/src/improv/linux/tests.rs) below is a device-side test and not what Home Assistant does.

The provisioning steps above persist the network before the final state and result are sent. If the result is lost, Home Assistant can therefore report `cannot_connect` although the Echo already saved the settings. Check whether the Echo joined the network before trying again.

The scripts and saved outputs are private local files and are not part of the repository. The flow script has SHA-256 `e4de3d3ad39c734ecf1a77539baad7886a950a98d8ba485f747545d0ae02acfe`. The library script drove the same synthetic client against the library alone and has SHA-256 `4fedb50c9d026174a11dd44b176955f57af2a047de10089975350e9e341f464e`. The synthetic client has SHA-256 `94579015c7ed30e4a035a13fd5c7361879910738d10c169a07b61d054c2f10c8`.

## Interfaces for the implementation

| Piece | Contract |
|---|---|
| Button input | a key event from the Echo's buttons (`/dev/input/event*`): long press opens or closes the window, short press authorizes. Owned by one small input service; nothing else opens the window |
| [`opendot-improv`](../peripherals/src/improv_service.rs) | Owns the button reader and drives one BLE controller during the window. Returns to waiting for the next physical gesture after the window closes. |
| [`opendot-improv-ble`](../improv-ble/src/service.rs) | The same contract behind a replaceable BLE backend, as its own crate and Buildroot package. Only one button owner can run. |
| [WifiTrial](../peripherals/src/improv/wifi.rs) | Takes credentials in memory and requires a storage callback. Only a successful callback cancels restoration. The `saved_trial` factory supplies the callback with the `improv-store` feature. The optional service calls it during an authorized trial. |
| Persistent Wi-Fi settings | a file OpenDot owns, preferred at boot when valid (`/data/opendot/wpa_supplicant.conf` next to `/data/opendot/api.key`) |
| Agent | The boot helper imports the saved profile. The running server follows address changes. |

## What is missing

- **First boot.** Stage 1 currently resets before starting userspace if there is no Wi-Fi configuration or no authorized SSH key. A first-time BLE flow needs a separate reviewed startup path that preserves recovery.
- **Setup just after a start.** Setup fails while `udhcpc` is still in the foreground just after a start; this must be fixed before an image includes Improv.
- **A hidden network after setup.** The stored profile and the runtime copy have no `scan_ssid`. After a reboot `S41wifi` finds the network with its [search by name](buildroot.md), 8 s later than a visible one. Before that reboot, a `wpa_supplicant` restarted by the recovery service does not find a hidden network again, and only the watchdog's restart after an hour brings it back.
- **Writable persistent storage.** OpenDot mounts `userdata` read-only in stage 1, and the kernel's [write guard](buildroot.md#writes-to-nand) refuses writes to it, so it cannot keep new Wi-Fi settings. This is the blocker: a writable OpenDot volume or a careful read-write `userdata` mount, with its own risk review.
- **Buttons.** The [bench](peripherals.md) reports Action as code 138. The simulated panel uses the same Session to reserve long presses and all taps inside the window for Improv. It cannot start a radio or write settings. The [Linux input reader](../peripherals/src/input.rs) now supports per-event monotonic times. The ARM64 guest checks the routing decision with queued events on both simulated panels. The optional [UL9 agent](voice-input.md#dedicated-ul9-agent) now consumes both decisions on a separate thread. Physical admission still requires verified microphone timing and polarity.
- **Bluetooth.** The Rust library now drives Linux management and ATT sockets. The optional UL9 worker requires exactly one controller and requests it only after the opening gesture. Advertising, phone connections and coexistence with Wi-Fi on the MT7663 remain unmeasured.
- **Network worker.** The worker selects a temporary profile, checks association and DHCP, and restores the original selection on cancellation. Publication and recovery are tested in isolation. The optional UL9 worker supplies the saved trial callback. The shipping image does not start it.
- **Key pairing without SSH.** A later step could let the device accept a key only inside the same kind of window (button, time limit, once); today the key comes only from the key file, and the agent ignores `NoiseEncryptionSetKeyRequest`.

## Standalone provisioning

Set `OPENDOT_IMPROV=1` for the optional image. The [S43 script](../buildroot/board/cannoli/S43opendot-improv) checks the exact slot, normal boot reason and zero trial flag in the device tree. In an image with `S42opendot-data` it starts only when `/run/opendot/data-state` reads exactly `persistent`, so not while `userdata` is read-only, skipped or still being mounted, and it skips startup if the store check fails, including on the current read-only system. A running service waits for the physical gesture before using Bluetooth. No change to stage 1 or flash access is included.

Use `/etc/init.d/S43opendot-improv` with `start`, `status`, `restart` or `stop`. Status checks the process executable, arguments and readiness after opening the buttons. Stop requests cooperative shutdown through a private RAM file and waits up to five seconds before reporting failure. The script never signals a saved PID. It does not respawn a failed worker.

Build with `cargo build --locked --release -p opendot-peripherals --features improv-store --bin opendot-improv`. Running the binary without arguments discovers the panel and waits for Action. It never opens a microphone or starts Assist. Both button owners take the same advisory lock on the evdev node. Other read-only diagnostics can still observe events. The service checks that the private store is on writable userdata before opening the input. Both owners repeat this check before advertising. Neither mounts storage.

If the binary is present at `/usr/bin/opendot-improv` and the normal configuration is absent, [S41wifi](../buildroot/board/cannoli/rootfs-overlay/etc/init.d/S41wifi) invokes `--prepare-empty`. The helper creates only a private runtime supplicant configuration without networks and takes the recovery lock during preparation. It refuses to overwrite an existing runtime file or ignore a saved, staged or previous profile. DHCP starts without waiting for association so a later trial can request a lease. An interrupted preparation that leaves a file in RAM prevents a second preparation until the runtime state is cleared. Installing this binary alone does not start the service or change the stage 1 boot requirements.

The ARM64 lab uses RAM-backed UBIFS, a virtual input device and the real service executable. With synthetic boot properties it checks both slots, duplicate starts, restart, stop and refusal of missing, malformed or non-normal handoffs. It checks empty preparation, refusal of a second owner, a long gesture without a Bluetooth controller, SIGTERM and device removal. The isolated supplicant lab separately starts with no networks and checks cancellation and commit. Neither lab tests physical Bluetooth, obtains a real wireless lease or changes a physical Echo.

## The `opendot-improv-ble` package

The [`improv-ble`](../improv-ble/src/lib.rs) crate is a thin service over the protocol, radio, Wi-Fi trial and storage code in `peripherals/`. It adds no second protocol stack and no crates.io dependency that `opendot-improv` does not already have. What it adds is a seam between the service and the radio, and a test suite on both sides of it.

- **[Backend](../improv-ble/src/backend.rs).** `BleBackend` opens a window and `BleWindow` steps it. `KernelBackend` implements both with the Linux management socket and the ATT listener described below. The tests supply a simulated radio.
- **[Gate](../improv-ble/src/gate.rs).** Reads the buttons without `EVIOCGRAB`, so other readers still see every short press. It takes the advisory lock on the evdev inode that the other two button owners take, so a second owner refuses to start. A mute press without a following switch report blocks Action.
- **[Service](../improv-ble/src/service.rs).** Waits for the gesture, checks the store, opens the radio and drives it every 20 ms at most. Bluetooth is not touched before the gesture. A failed window is reported and the service waits for the next gesture. The radio stays off if more than 250 ms pass between the button release and the end of the store check. Loss of the button device ends the process, and nothing restarts it before the next boot or a manual `start`.
- **[Notices](../improv-ble/src/notice.rs).** The log has a fixed set of messages with an error kind at most. A failed save has its own message, because an error after the final rename can leave the new profile in place. No type in this crate stores an SSID or a passphrase.
- **[System calls](../improv-ble/src/sys.rs).** The only unsafe code of the crate: one handler for SIGTERM and SIGINT, and the monotonic clock.

`opendot-improv-ble` without arguments runs the service. `--managed` also maintains the readiness and stop files of the init script, `--check-store` tests for the writable profile store and `--version` prints the version. Anything else exits with status 2.

**Why no BlueZ.** A BlueZ backend would add `bluetoothd`, D-Bus and GLib to the image and a second owner of the controller. Its GPL-2.0 daemon would be a separate process and so no licence obstacle. The kernel already provides what one advertisement and one ATT peer need, and the service then has no daemon to start, supervise or stop.

**Identify is not offered.** Capabilities stay zero. The LED ring has its own owner, and no safe interface for a third process exists yet.

**A crash or a failed cleanup can leave the controller on.** The service powers Bluetooth off when a window ends, also on an error or a stop. SIGKILL and a panic, which aborts in a release build, skip that step, and a controller that refuses a command during the cleanup ends it early. The advertisement then ends by itself after at most 60 s, but the controller stays powered. A later window does not turn it off either, because it restores the power state it found, so a restart of the Echo is the way back. While the old advertisement still exists, a new window fails. The commands that could clean this up are private to `peripherals/`.

**No `recover-hold`.** The service coordinates with [Wi-Fi recovery](wifi-recovery.md) through the file lock and the restore marker described under [DHCP evidence](#dhcp-evidence) and [profile restoration](#isolated-profile-restoration), not by creating `/run/wifi/recover-hold`. That file is a person's manual hold: a trial refuses to start while it exists and never removes it. The kernel releases the lock on every exit, including SIGKILL, which a file created by the service could not guarantee.

### Enable it

The package is off by default and no defconfig selects it. To include it, add one line to `buildroot/configs/opendot_cannoli_defconfig`:

```
BR2_PACKAGE_OPENDOT_IMPROV_BLE=y
```

`tools/build-image.sh` has no switch for it yet and writes `.config` again from the defconfig on every run, so a line added to `.config` is lost there. Do not set `OPENDOT_IMPROV=1` in the same build: the build stops with an error, because both services want the same buttons and radio.

A change in `improv-ble/`, `peripherals/`, `Cargo.toml`, `Cargo.lock` or `.cargo/config.toml` rebuilds the package on the next build. A different Rust toolchain does not; run `make opendot-improv-ble-dirclean` first. Switching the package off removes its files from the target directory. A kernel that is already built does not pick up the options below by itself; run `make linux-reconfigure` in the Buildroot output directory after switching the package on. The package declares `MIT or Apache-2.0`, the licence of the crate, and gives both texts to `make legal-info`.

The package installs `/usr/bin/opendot-improv-ble`, `/etc/init.d/S43opendot-improv-ble` and the reviewed crate notices. The [init script](../buildroot/package/opendot-improv-ble/S43opendot-improv-ble) has the same start conditions as the S43 script under [Standalone provisioning](#standalone-provisioning): slot A or B, normal boot reason, zero trial flag, in an image with `S42opendot-data` a `/run/opendot/data-state` of exactly `persistent`, and a writable store. `S43` runs after `S42opendot-data`, so the state is decided or still open by then, and an open state starts nothing. An update runs `S42opendot-data stop` first, which makes `/data` read-only; a window after that fails its store check and does not turn Bluetooth on. On the current read-only system the store check fails, so it starts nothing.

`S41wifi` runs `--prepare-empty` only for `/usr/bin/opendot-improv`. The new package therefore needs an existing Wi-Fi configuration at boot, even one that no longer works. It changes a network and does not cover a first boot without any.

## Hardware readiness

This compares the tree with what the service needs. Nothing in this table was measured on an Echo for this package.

| Need | In the tree | State |
|---|---|---|
| `CONFIG_BT`, `CONFIG_BT_MTKSDIO`, `CONFIG_RFKILL`, `CONFIG_MMC` | [base configuration](../buildroot/board/cannoli/echo64/configs/mt8519-612-base.config) | set. `BT_MTKSDIO` selects `BT_MTK` |
| `CONFIG_BT_LE` | not named in the base configuration | on through the Linux 6.12.120 Kconfig default. The resolved configuration of a local build has it set |
| `CONFIG_INPUT_EVDEV`, `CONFIG_KEYBOARD_GPIO` | base configuration | set |
| Bluetooth firmware | `/lib/firmware/mediatek/mt7663pr2h.bin` from [opendot-mt7663-firmware](../buildroot/package/opendot-mt7663-firmware/opendot-mt7663-firmware.mk) | installed in the root filesystem and copied into the stage 1 initramfs, which the built-in driver needs. `btmtksdio` requests this name for SDIO ID 7663 |
| Wi-Fi firmware on the same chip | `mt7663_n9_v3.bin`, plus the patch file above | installed the same way |
| Shared patch semaphore and slow power-up | echo64 patches [0008](../buildroot/board/cannoli/echo64/patches/mt8519-612/0008-wifi-mt76-mt7615-retry-patch-semaphore.patch), [0012](../buildroot/board/cannoli/echo64/patches/mt8519-612/0012-bluetooth-btmtksdio-retry-low-power-cmd.patch) and [0015](../buildroot/board/cannoli/echo64/patches/mt8519-612/0015-mmc-pwrseq-simple-hold-reset-pre-power-on.patch) | applied. Wi-Fi waits for the Bluetooth patch download, the low-power command is retried, and the SDIO reset pulse is longer |
| SDIO bus in the device tree | `mmc1` in [mt8519-amazon-common.dtsi](../buildroot/board/cannoli/echo64/dts/mt8519-amazon-common.dtsi) | non-removable, SDIO interrupt, reset sequence on GPIO 68. Bluetooth needs no node of its own because SDIO enumerates the function |
| Bluetooth public address | no property in the device tree and no code that sets one | the address is whatever the chip reports. The radio guard refuses an all-zero or all-ones address. Whether it is unique per unit is not known |
| Action, Mute and the mute switch | [cannoli device tree](../buildroot/board/cannoli/echo64/dts/mt8519-amazon-cannoli.dts), codes 138 and 113 and switch 14 | present. Physical timing and switch polarity remain open |
| BlueZ, D-Bus | not in the image | not needed |
| Writable `userdata` at `/data` | mounted read-only | **blocks the service** |

These are the kernel options, for a configuration that does not start from the echo64 base. The package requests the same ones through Buildroot's kernel fixups, which leaves an option that is already set alone.

```
CONFIG_BT=y
CONFIG_BT_LE=y
CONFIG_BT_MTKSDIO=y
CONFIG_RFKILL=y
CONFIG_INPUT_EVDEV=y
```

`BT_RFCOMM` and `BT_BNEP` in the base configuration are not used by this service.

## Offline checks of the package

`sh tools/improv-ble-check.sh` runs four stages, or only the ones named on its command line. It needs a Rust toolchain, Docker and unprivileged user namespaces. Set `OPENDOT_HEAVY_LOCK` to a file to share a build lock with other checkouts.

| Stage | What it does |
|---|---|
| `rust` | formatting, Clippy with warnings as errors, the test suite, and a comparison of the crate's dependency set with that of `opendot-improv` |
| `lab` | the real Wi-Fi trial, lease guard, DHCP hook and profile store in a private user, network and mount namespace |
| `shell` | ShellCheck and BusyBox `ash` syntax checks, then the init script against a stand-in service |
| `arm64` | a static `aarch64-unknown-linux-musl` build, ELF checks, the test suite and command line checks under `qemu-aarch64` |

The test suite has these parts.

- **[Protocol](../improv-ble/tests/protocol.rs).** UUIDs and advertisement bytes. Every length, truncation, extension and single-byte change of a command against a separate reference parser, then 60,000 random frames from a fixed seed. Hostile clients before and after authorization. Credentials cannot be read back over GATT. Quotes, newlines, backslashes and control characters in both fields.
- **[Service](../improv-ble/tests/service.rs).** The service loop on virtual time with evdev records, a simulated radio and a simulated Improv client: the 5 s gesture, 300 s window, 60 s authorization, second long press, failure and retry, a trial that hangs, storage failure, termination, lost input, mute and a broken link. Captured notices are searched for the SSID and passphrase.
- **[Gate](../improv-ble/tests/gate.rs).** Mute presses without a switch report, a mute key held at start or found after an overflow, incomplete reports and a flood of reports.
- **[Store](../improv-ble/tests/store.rs).** 60 writer processes are killed with SIGKILL while saving. Every time the profile that loads afterwards is a complete old or new one.
- **[Wi-Fi lab](../improv-ble/tests/wifi_lab.rs).** A wrong passphrase leaves the network and stored profile untouched and a retry succeeds. The recovery lock is held during a trial and free afterwards. A manual hold refuses the trial and stays in place.
- **[Command line](../improv-ble/tests/cli.rs).** Arguments, error output, the button lock and termination.

### Verified offline and still open

| Checked offline | Needs the bench Echo |
|---|---|
| wire format, state machine and time limits | advertising, connection and range of the MT7663 |
| trial, rollback and publication against a simulated supplicant | a real association and DHCP lease, and Wi-Fi during advertising on the shared chip |
| process death while saving | power loss during a NAND write |
| button logic on synthetic evdev records | press timing and mute switch polarity |
| init script conditions with a stand-in service | start from a real boot, and power-off of the controller afterwards |
| protocol against the simulated client here and the library in the mock run above | the Home Assistant flow over the air |

Read the results with these limits.

- The simulated radio passes ATT messages in the same process. Inside a window it feeds button events one at a time with the current time, where the real listener passes the whole batch with its own timestamps. The batch rules have their own tests in `peripherals/`. The kernel sockets are covered by the ARM64 guest runs described below, which use `opendot-improv` code and not this binary.
- User-mode QEMU passes system calls to the host kernel, so it checks the ARM64 code and not the OpenDot kernel.
- After a handshake that ended without a connection, the trial looks for `[TEMP-DISABLED]` on its own entry, which is how the supplicant marks a connection lost during the handshake, as with a wrong passphrase. It then tries again at once. The client sees `UNABLE_TO_CONNECT` when such a handshake ends 15 s or more after the start and 7 s or more after the first one. If the 100 ms status poll never sees the handshake, or the access point refuses the client before it, the client sees it after the 45 s limit.
- The request buffers and the passphrase are overwritten with zeros after use. These are ordinary writes, which a compiler may in principle remove, and no test inspects freed memory. The copy of the SSID in the [trial](../peripherals/src/improv/wifi.rs) is freed without being cleared.

## Linux button owner

The `ul9-improv` feature includes the writer and the [button thread](../agent/src/live_voice/buttons.rs) of `ul9-button`. Without the writer that thread cancels a long press and opens no window. It depends on admission to the encrypted UL9 agent, including a provisioned key and verified hardware. The standalone service above does not depend on voice admission or an API key.

[Buttons](../peripherals/src/improv/buttons.rs) reads one nonblocking evdev descriptor with monotonic timestamps. Poll it until it reports a decision. A short tap can request Assist only with a known open mute switch. The caller must still check the live microphone gate and voice session. A missing switch transition after a Mute press blocks Action, including when a held Mute key is recovered from an overflow snapshot.

On a Window decision, call `serve_window` immediately with the selected controller and a shutdown check. This opt-in `improv-store` loop takes over the same reader, waits at most 20 ms between idle steps and supplies `saved_trial` to the radio. It can block during controller setup, trial cleanup or persistence. It must run outside the capture thread. The optional S43 service waits for a physical gesture.

The whole input batch is checked before accepting a Wi-Fi request or persisting a ready trial. A lost or incomplete report, timestamps in the future or going backwards, an edge older than 250 ms, or multiple Action gestures in one batch close the window. An overlapping Mute transition cancels the gesture. The 250 ms limit is a conservative initial choice pending measurements under load. Gesture duration and authorization expiry use the kernel edge times. A tap begun before authorization expires cannot renew it after expiry.

## ATT transport core

The [GATT connection](../peripherals/src/improv/gatt.rs) owns the only mutable borrow of a session for one connected ATT bearer. Bind it to one peer for the lifetime of that socket. Drop it on disconnect, input failure or transport error. A new peer then needs a new physical gesture. Drive timers with monotonic time even when there is no traffic. Drain the returned PDUs in order before closing on an empty state. A worker must return its original attempt token and recheck it before any persistent change.

A peer that has subscribed to the state gets the current state again after every 30 s without a request or a change, in `AUTHORIZATION_REQUIRED` and `AUTHORIZED` only. Home Assistant's client [hangs up after 90 s without traffic](#what-home-assistant-does), also while a person is still typing the password, and that disconnect ends the window. With 30 s one notification can get lost on the way and the next one still comes 30 s early. The repeat starts no timer of the Echo again: the window still ends after 300 s, the authorization after 60 s and an attempt after 45 s. A peer that has not subscribed gets nothing.

The form, the press and the whole attempt of at most 45 s must fit into the window: an attempt that is still running when the window ends is stopped. With a client that does not subscribe and hangs up when idle as Home Assistant does, the form must be sent within 90 s. A form that is left open now keeps the window open until its 300 s are over. A second long press closes it earlier.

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

**Final-PDU path counters and close timing (21 December 2026), separate from the counts, from the diagnostics above and from the paired runs below.** Two series ran the [two-controller probe](../tools/improv-probe/btvirt/pair.rs) in fresh ARM64 guest boots from pristine `c6196e5` plus private patches that print counts and times only. Counting by length and value alone puts the final state notification on handle 7 and the refusal error notification on handle 10 in one class, because both carry the value 4. The first series therefore classified each complete ATT notification by exact handle and value. It counted them at the sender's `send`, at the input of the virtual controller's `send_acl` before its connection lookup, at the forward or missing connection, at the write to the peer's VHCI and in the receiver's drain, which runs until the peer closes and has no later window. It stopped at the first boot that did not pass or after 20 boots.

- Boots 1 to 7 passed. In each, the state, the refusal and the result were counted once at the `send_acl` input, forwarded once and written to the peer in full, and the receiver drained the exact pair of a 4-byte state and a 6-byte result.
- Boot 8 missed. The sender's `send` returned 4 and 6 with `errno` 0. The state (handle 7) and the refusal (handle 10) were each counted once at the input, forwarded and written in full. The final result (handle 15) was not counted at the input, no missing connection was counted and no other class differed from the passing boots. The peer drained only the 4-byte state.
- The filtered output of boot 8 also counts one alarm among eight dropped lines, against one dropped line and no alarm in each passing boot. The filter keeps no raw lines, so their content is unknown.

Read the first series with these limits.

- The loop stopped at its first miss, so 7 passes before one miss are not a rate.
- The result shows only that the final result was not counted at that input. Whatever happened lies before the counter, which includes the sender's accepted `send`, the guest's Bluetooth path to VHCI, the VHCI read in `btvirt` and its H4 packet handling. Nothing shows that the kernel caused it, and it is not necessarily the same cause as the earlier misses.
- The instrumentation has no baseline and may change timing. The run is simulated.

A separate first timing harness ended at boot 1 before any data, because the guest's volume guard refused the extra kernel command-line word that carried the arm. The replacement series kept the exact command line and its guard and read the arm from a small file in the initramfs. It ran 18 fresh sequential ARM64 virtual boots, six per arm in a fixed order with no retries. The arms were no pause, a 100 ms pause after the final sends and before the accepted socket closes, and a 100 ms pause after that close and before the controller settings are restored. Times come from the guest monotonic clock, relative to the return of the first final send.

- All 18 boots passed with the exact pair, and each class had one input, one forward and one full write.
- In boot 8 of this series, a no-pause boot, the result was counted at the input at +1.824 ms. That is after the socket close ended at +0.718 ms and the restore began at +0.776 ms, and both notifications were still delivered. In two of the six boots with the pause before the close, boots 4 and 14, the result was counted inside the pause. In all 18 boots the state was counted before the first final send returned.
- Six boots per arm give no rate and cannot show causation. No boot lost a notification, so the series shows no change in loss in either direction.
- No arm is uninstrumented, and the instrumentation, the pauses and the file-based arm may change timing. The event order describes these boots only. Counting starts at the `send_acl` input, so loss earlier in the guest kernel is attributed only by elimination.
- The shipping radio guard is unchanged. The pauses are diagnostic factors and not a proposed delay, and nothing here concerns a physical controller.
- The sanitized summaries are private local evidence and are not part of the repository, and no raw logs were kept. The first series has summary SHA-256 `050b61878ff26732b9b4bb940d2d1932bcc8dc1fa18a801c17ba9c289d9ca1fa` under manifest `ec338ecfa5fe3af8854ca66cc7621ea7232bd9725eb92e4346651d1c876bcb2f`. The timing series has summary `b4ffc10eeb434a22cfe139fb9eb465c9d12ebe0c6f696927b7d0423ad1530f43` under manifest `393e1756b222eb9d7816a5a87ad7a2a335cffa8dc99c8cece04dfc19432f3451`. Every listed log and summary matched its manifest when this entry was written.

**Credit and socket-queue diagnostics (21 December 2026), separate from the counts, from the diagnostics above and from the paired runs below.** Two series ran the [two-controller probe](../tools/improv-probe/btvirt/pair.rs) in fresh ARM64 guest boots, 6 boots in the credit series and 8 in the queue series. Both were built on the private patches of the series above and printed counts and times only. Both used a private `btvirt` that can withhold one Number Of Completed Packets event (NCP), the controller message that gives a buffer credit back to the host. In the hold arms a 10 ms timer withheld the NCP of the final state notification. A connection teardown before the timer expired cancelled the hold.

The credit series had three arms with two boots each, run in the order no hold, hold, two credits, two credits, hold, no hold.

- **No hold.** One controller credit and no withheld NCP.
- **Hold.** One credit and the state NCP withheld.
- **Two credits.** Two credits and the same hold.

In the credit series both hold boots missed the result. The sender's `send` returned 4 and 6 with `errno` 0. The state notification and the refusal error notification reached the controller input and the write to the peer, but the result never reached the controller input, and the receiver drained one 4-byte PDU. The teardown cancelled the hold in both boots. Both no-hold boots and both two-credit boots passed with the exact pair.

The queue series had four arms with two boots each, in a palindromic order. The sender compared the send buffer size of its ATT socket with the socket's free send space. The difference is the number of bytes still charged to the socket. The first sample was taken right after the second final send returned.

- **One credit, hold, one sample.** The sender took the first sample and closed as before.
- **One credit, hold, bounded wait.** After the first sample the sender polled every 2 ms for at most 100 ms until nothing was charged, then closed.
- **One credit, no hold, bounded wait.** The same polling without a withheld NCP.
- **Two credits, hold, bounded wait.** The same polling with the hold.

The queue series showed the following.

- In all four boots with one credit and the hold, 896 B were still charged to the socket at the first sample.
- Both one-sample boots missed the result as in the credit series. The receiver drained one 4-byte PDU and the result never reached the controller input.
- Both bounded-wait boots with one credit and the hold passed. The 10 ms timer fired and released the hold, the controller input counted the result after the release, and the receiver drained the exact pair. In both boots the controller had counted the result before the first poll that read nothing charged. That poll came 11.142 ms and 14.900 ms after the first sample.
- The no-hold boots and the two-credit boots showed nothing charged at the first sample, and all four passed with the exact pair. In the two-credit boots the socket read nothing charged while the state NCP was still held.

Hypothesis, not observed. With one credit and the state NCP withheld, the result packet may have stayed in the kernel's send queue for the socket until the teardown purged the queue. The guest kernel source (Linux 6.12.120) holds a packet there until a controller credit is free and purges the queue when the connection is deleted. The purge, the credit count and the packet's place in the queue were not observed, and the loss is inferred from the counters by elimination. The second credit and the bounded wait avoided the miss in these boots, which is consistent with the hypothesis and does not prove it.

Read both series with these limits.

- Free send space says only that the socket no longer holds the charge. The kernel drops that charge before it submits the packet to the driver, and a queue purge or a failed submission also leaves it at zero. Zero therefore shows neither a handoff to the driver nor receipt by the controller or the peer. Receipt here is judged from the controller input counters and from what the peer's receiver drained.
- Six and eight boots are separate series with two boots per arm, so they are not rates, and neither series was rerun.
- The first sample comes right after the second send returns. The 11.142 ms and 14.900 ms figures therefore run from that sample and not from the send itself, and the 2 ms poll interval limits their resolution.
- Nothing here shows that the kernel send queue explains the earlier miss, which had no hold.
- The instrumentation, the hold and the polling may change timing, there is no uninstrumented baseline and the runs are simulated with virtual controllers. The shipping radio guard is unchanged. The hold and the bounded wait are diagnostic factors and not a proposed delay, and no production change was made or is implied.
- The sanitized boot logs, summaries and manifests are private local files and are not part of the repository. Each boot log holds only the numeric lines that a whitelist filter kept from the console. The credit series has summary SHA-256 `830a4706838d3ed0063e630f98f73d27d39fdb2d1ac2cae84b30e63c91694080` under manifest `5f1ed6964cb090d7028434505b0beba7c9880da2ff00adb4d59ce4261e7afa26`. The queue series has summary `95f2deed321daacaf2e99f917ce17f291ba1d8eb37ca1ae6eb32d3882233af8a` and aggregate `40fb99723641f4b152fd64b5f9709296143b1e5d50ffa51bbaa297ac495f3088` under manifest `2c31865ee74853fed8f01fecdeee5f8dfa8e8f80820fce279b6c3e2553cbb4c4`. Every listed file matched its manifest when this entry was written.

**Power and close-pause followups (21 December 2026), separate from the credit and queue entry above.** Two further series ran the [two-controller probe](../tools/improv-probe/btvirt/pair.rs) in fresh ARM64 guest boots, 6 boots each in a fixed order with no retries. Both used one controller credit and the private `btvirt` from the entries above, and both printed counts and times only. The hold arms withheld the state NCP for 10 ms as before. Times come from the guest monotonic clock and count from the return of the first final send. Figures that say after the close count from the return of the socket close, and restore figures are durations.

The power series asked whether the controller power-off in `Controller::restore` cancels the hold. [`Radio::step`](../peripherals/src/improv/radio.rs) calls it when the server ends. In the probe's stock flow the controller starts powered off, `acquire` powers it on and `restore` powers it off. In the prepowered flow the probe powered the controller on before the GATT phase, so `restore` left it on, and the probe powered it off after the peer finished. Two prepowered boots without the hold served as controls. The close-pause series kept the stock flow in every arm and placed a 100 ms pause nowhere, before the socket close, or after the close and before the restore. The power series added probe-only instrumentation. Its unmodified rebuild produced a `listen` binary with SHA-256 `6bf9478e4c2add32c39208746c4bf0dbfc082ee6d3918c816fbe9ab1c8ae59fc`, the same hash as the queue series binary, and the close-pause series ran a `listen` binary with that hash.

| Series and arm | Boots | Outcome |
| --- | --- | --- |
| Power, probe starts off, hold | 2 | Both missed. The restore took 45.922 and 48.352 ms and the HCI disconnect fell inside it. The hold was cancelled before its timer ended and the result never reached the controller input. |
| Power, prepowered, hold | 2 | Both passed. The timer released the hold at 12.170 and 9.978 ms and the input counted the result at 12.684 and 10.393 ms. The restore took 0.031 and 0.034 ms. |
| Power, prepowered, no hold | 2 | Both passed. The input counted the result at 0.261 and 0.246 ms and the restore took 0.029 and 0.032 ms. |
| Close pause, none | 2 | Both missed with the same signature as the power arm that started off. |
| Close pause, before the close | 2 | Both passed. The input counted the result at 10.943 and 9.617 ms, inside the pause and before the close. |
| Close pause, after the close | 2 | Both passed. The input counted the result 9.202 and 10.360 ms after the close returned and before the restore began. |

The boots that started off missed as the queue series did, and the four prepowered boots passed. In the two prepowered hold boots the HCI disconnect came 4.117 and 4.017 s after the close. The two prepowered boots without the hold recorded no HCI disconnect, so only the peer's closure was observed, 4.138 and 4.266 s after the close. In all four the peer had read the second PDU long before. In the guest kernel source (Linux 6.12.120) `HCI_DISCONN_TIMEOUT` is 2000 ms, `__hci_conn_add` stores it as the connection's disconnect timeout and `hci_conn_drop` doubles it for a connected incoming LE link when the last reference drops. That gives about 4 s and is consistent with the measured delays, but the disconnect timer was not traced. The power comparison is confounded in timing. The prepowered flow also removed the power command from `restore`, which shortened it from about 46 and 48 ms to about 0.03 ms, and the link stayed up past the 10 ms timer. The series therefore cannot separate the power-off from the time of the disconnect relative to the hold.

In the close-pause series the no-pause boots missed again and both pause arms passed, so in these boots the result reached the controller input when the pause let the timer release the hold before the restore began. In the two after-close boots `btvirt` wrote the result toward the peer controller at 9.941 and 11.128 ms, more than 90 ms before the restore began at 100.941 and 101.563 ms. The write time does not show when the peer received the PDU. The peer's receiver read the second PDU at 146.837 and 150.240 ms, after the restore, which shows only when it polled. In all six boots the HCI disconnect fell inside the restore, about 0.6 to 1.2 ms after it began, and in the pause arms it followed the result.

Read both series with these limits.

- Two boots per arm are not rates, the orders were fixed and neither series was rerun.
- The evidence is timing in a virtual controller mock. In four of the six close-pause boots the disconnect lay within 1 ms of another sender stamp, so the series claims the restore window and not the order inside it. No such overlap touched the result input or write.
- The hold, the pauses, the explicit power-on and the instrumentation are lab constructs that may change timing, and there is no uninstrumented baseline.
- The probe starts the controller powered off. That is a lab setup and not shown to be the production default, and nothing here concerns a physical controller.
- Nothing here explains the earlier miss, which had no hold. The shipping radio guard is unchanged, the pauses and the prepowered state are not a proposed fix and no production change was made or is implied.
- The sanitized boot logs, summaries and manifests are private local files and are not part of the repository. Each boot log holds only the lines that a whitelist filter kept from the console. The power series has summary SHA-256 `0dedf338c3eb73f96950712cd919a42ab64c6423f6911206c29d729e6420ab65` under manifest `74523fd85eab3ebc486d54ba553fcadedb0072a362071407ee204fc5ba2e7520`. The close-pause series has summary `6d9ba3980a0839fa05b6cd7005df7470380be904b0456e42a2c32bab2372a5f3` under manifest `774c8512f4aa39898c3ac9b19692ef1e06e16d1ced56f20259db264a8caea00d`. Every listed file matched its manifest when this entry was written.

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

These tests assert invariants and not counts. The fillers are identical, so the tests show that they arrive unchanged and in the expected number but not the order of individual fillers. The final notifications differ, so after a partial drain the peer receives a prefix of the 4-byte `PROVISIONED` state and the 6-byte `RESULT`, in that order, and that prefix can hold none, one or both of them. A step that returns without an error and without a further server has delivered the whole pair, and a step that returns `WouldBlock` has delivered fewer than two notifications. In every case the commit ran once and none was restored. In the first two tests the connected peer sees end of stream. In the third the peer is gone, so it sees nothing. The counts below are measurements and are not asserted. With Linux 6.18.9 on x86_64, 15 native runs and 15 runs under `qemu-aarch64`, which passes socket calls to the host kernel, gave the same numbers every time. A full queue held 167 messages of 247 bytes or 278 messages of 1 byte. After one filler was read, one of the two final notifications fit and the other was refused, so the step returned `WouldBlock` with one notification delivered. The default send buffer, `net.core.wmem_default`, was 212992 bytes in these runs. Another kernel or buffer setting can give other counts and another split of the final pair, and the tests accept any split.

These tests use no Bluetooth socket, no VHCI controller and no radio. They show how the server reacts to a refused or broken send and that the commit survives it. They do not explain the VHCI miss in boot 16 of the sender and receiver diagnostic, where `send` returned 4 and 6 with `errno` 0 and the receiver's drain saw one 4-byte PDU, because a send accepted by the local socket never reaches the `WouldBlock` or `BrokenPipe` paths covered here. The socket counts above come from the host kernel and say nothing about VHCI. Whether the second notification was not transmitted, was dropped by the virtual controller or arrived after the drain remains open.

## DHCP evidence

The [lease guard](../peripherals/src/improv/lease.rs) holds the same nonblocking file lock as the recovery supervisor. Acquire it before changing the network. A manual hold or unfinished link restoration prevents acquisition. The guard opens a pidfd for the existing `udhcpc` and checks its name and PID file. The [Buildroot hook](../buildroot/board/cannoli/rootfs-overlay/usr/share/udhcpc/default.script.d/90-opendot-improv) records events only while the private trial directory exists in RAM. Each `bound` or `renew` records the DHCP client PID, the start tick of its default script and the assigned IPv4 address. Other events on wlan0 clear that evidence.

Call `renew` once with the temporary network ID and a fresh supplicant status. Keep polling `ready` with new statuses. On the first later centisecond it signals the client through the pidfd: SIGUSR1 renews an address the interface already has. Without one, SIGUSR2 and at the next poll SIGUSR1 start a new search. A guard that is dropped between the two sends the SIGUSR1. The delay keeps a fast reply distinguishable from an earlier script started in the same tick. This uses the Linux ARM64 proc clock of 100 ticks per second. A renewal with no lease after 1 s becomes a new search, once. The signals are not repeated, because SIGUSR1 makes a client that just got its lease renew it. The two are sent at separate polls, because udhcpc does not guarantee the order of signals that arrive together. A client that is still in the foreground, where S41wifi waits for it, only gets SIGUSR1: released there, it would never return, and the recovery supervisor would wait for S41wifi. The guard tells the two apart by the session, which udhcpc leads once it is in the background. A positive result requires a script started after the association check and, after a release, no earlier than its SIGUSR1, the same running client, the selected network in COMPLETED state, the matching address and an up default gateway route on wlan0. This does not establish that the gateway answers or that Home Assistant is reachable.

The isolated ARM64 guest signals a stand-in DHCP client and executes the real hook via a stand-in default script. It checks PID ownership, address, deconfiguration and refusal without a route. Unit tests cover matching and stale receipts with synthetic routes. No network is configured in these tests.

## Isolated profile restoration

Run `ALOOP_IMAGE=<lab-image> sh tools/improv-probe/wpa.sh <wpa_supplicant-2.11.tar.gz>` on Linux with the image built from `bootctl-ubi/lab/ci.Dockerfile`. The script verifies the archive and builds the none driver. It first loads the files of `tools/wifi-config-cases.sh` and checks that `wpa_supplicant` and the [comparison before a restart](wifi-recovery.md) read them alike, then loads two valid files and 6521 damaged variants of them and checks that the comparison never finds a match where `wpa_supplicant` refuses the file or loads other networks. In a separate network namespace with loopback only, three trials select a temporary profile and drop it. The fixture checks the enabled and disabled profiles, unchanged configuration and socket cleanup. It cannot exercise wireless association or DHCP.

The worker expects exclusive control and at most 16 original profiles. It requests RECONFIGURE if normal restoration fails. A pending [recovery marker](wifi-recovery.md#provisioning-and-recovery) lets the supervisor retry after a failed reload or abrupt process death. The fixture kills a fourth trial with SIGKILL and runs the recovery script against the real supplicant with simulated process metadata. It checks the recovered profiles and pending DHCP renewal. After persistence the worker rechecks the disabled profiles against its snapshot and removes them from memory. It requires the selected network to be the only remaining current profile. A failed cleanup leaves a reload request for the supervisor.

## Profile storage

The Linux feature `improv-store` provides [Store](../peripherals/src/improv/store.rs). The caller supplies an existing, exclusively managed 0700 directory on a filesystem with flock, atomic replacement and file and directory fsync. The directory is pinned through procfs. Each profile is a private 0600 regular file with one link. The store rejects a replaced directory, symlinks, extra hard links and unsafe permissions.

The file contains one WPA2 network with a hexadecimal SSID and a derived PSK. The PSK uses the WPA2 PBKDF2-HMAC-SHA1 parameters through `ring`. This avoids quoting differences between the control socket and the file parser. Treat all three files as credentials. The PSK grants access to the network. The SHA-256 comment detects accidental corruption and provides no authentication.

A save syncs and verifies `wpa_supplicant.conf.new` before each rename, then syncs the directory. It preserves the last valid active profile in `wpa_supplicant.conf.prev` before publishing `wpa_supplicant.conf`. Loading ignores the staging file and checks the exact format and digest. Missing or corrupt active content permits fallback to the previous profile. An unsafe active file fails closed. After a directory sync error the renamed file may already be visible. Recheck the selected profile before deciding whether to restore a live connection.

Run `cargo test --locked -p opendot-peripherals --features improv-store` on Linux. The isolated supplicant fixture also exits the writer immediately before and after each of the two renames. A fresh reader checks the selected bytes, Python independently derives the expected PSK and a fresh supplicant lists the selected network. These process exits on tmpfs exercise visibility of completed renames. Physical power loss and NAND durability remain unverified. The installed agent only enables the reader.

## Reading a profile at boot

After verifying the selected system and mounting userdata read-only, stage 1 prepares the existing TECHO5, Fire OS or image configuration. If an OpenDot profile exists, PID 1 invokes the selected system's static `opendot-agent stage1-wifi`. The command takes no options, uses fixed paths and exits without starting a server. It reads `/mnt/data/opendot` with the same validation as the writer. It preserves a single uppercase two-letter country setting from the initial configuration and atomically renames a 0600 file into the RAM overlay at `/newroot/etc/wpa_supplicant/wpa_supplicant.conf`.

If the active profile is missing or damaged, the reader tries the previous generation. Unsafe metadata, an unavailable reader, ambiguous country settings or no usable saved generation leave the initial configuration in place. Stage 1 still resets if no configuration or SSH key is available. This fallback covers file validation. A valid profile has priority, and the configuration it replaces stays in `/etc/wpa_supplicant/fallback.conf`; `S41wifi` adds its networks with a lower priority, so a saved network that does not exist no longer leaves the unit without network ([writable userdata](writable-userdata.md#stage-1)). No step of this import writes userdata. Saving a profile needs the [writable userdata](writable-userdata.md#integration) build.

The rootfs binding tests take `WIFI_AGENT` pointing to a native agent build and exercise both slots, fallback, permissions, country handling and unchanged stored profiles. The ARM64 Improv guest runs the production import and S41wifi configuration functions against read-only UBIFS backed by mtdram, then checks the recovery script against escaped and mismatched SSIDs. These tests use synthetic profiles and no radio.

## Before Improv enters a released image

When startup added searches by name, the [recovery service](wifi-recovery.md#names-after-the-connection) turns them off only while the ids of `list_networks` are the positions of the blocks. The separate handling of a quick start does not cover this case. `wpa_supplicant` 2.11 goes on numbering after `RECONFIGURE`, so every name then stays on until a restart. Before Improv enters a released image, ids have to be mapped by position, with these limits:

- the complete list equals the runtime file in count, ordered SSIDs and disabled flags;
- one common nonnegative offset applies to all rows, and the current id and the recorded positions are translated through it;
- the `[CURRENT]` row is consistent with the status;
- extra profiles, gaps, ambiguous duplicates and mismatches are rejected;
- the same check runs before names are turned on.

The tests have to cover repeated real `RECONFIGURE`, a failed and an interrupted trial, ids shifted in both directions, duplicate SSIDs with different own choices, a cut list, a leftover trial profile and the return after 120 s.

## Publishing a successful trial

With `improv-store` enabled, [saved_trial](../peripherals/src/improv/wifi.rs) checks the mount ID of the locked profile directory before changing the network. The mount must be the root of `ubi0:userdata` at `/data`, with both the mount and UBIFS writable. No code in this path mounts or remounts it. The shipping image does not provide that writable mount.

With the recovery lock held, the [publisher](../peripherals/src/improv/store/publication.rs) renames `improv-restore` to `improv-publish` before updating the profile. It checks the active file against the intended bytes, updates the copies in `/etc/wpa_supplicant` and `/run/wifi` and checks the active file again. It then changes the marker back to `improv-restore` until the selection cleanup finishes. While publication is pending, the supervisor must reconcile the RAM copies before asking the supplicant to reload. A failed or missing BLE reply after a rename can coincide with a committed profile. Check the resulting connection before starting another trial.

The [isolated supplicant test](../tools/improv-probe/wpa.sh) uses the none driver and tmpfs. With and without an initial profile, it exits before the stored update, after that update, between the RAM copies and after both copies. It also checks uninterrupted publication. Recovery preserves the initial profile or empty configuration before the update and loads the new profile after it, reconciling both RAM copies when a profile exists. The test checks only the empty pending DHCP renewal marker. It exercises internal publication after checking that public trial preflight refuses tmpfs.

The ARM64 guest sets up a 16 MiB RAM MTD device with no physical flash attached. It creates a dynamic UBI volume, saves two profiles, checks the previous generation, unmounts and mounts read-only. It verifies the new profile and refusal of a writable trial there, then remounts for the stage 1 test. This is a clean remount test. It does not simulate loss of power during a NAND operation.

The [guest script](../tools/improv-probe/init) configures a dummy `wlan0` with a static test address and seeds the boot and runtime Wi-Fi configurations from the existing profile. The [ATT probe](../tools/improv-probe/btvirt/pair/gatt.rs) passes synthetic credentials to the production `wifi::saved_trial`, which persists through `Store::save_wifi` on writable RAM-backed UBIFS. A [synthetic supplicant](../tools/improv-probe/btvirt/pair/gatt/supplicant.rs) answers the control-socket commands and supplies association status. The stand-in DHCP client responds to the renewal signal by invoking the real lease hook through a stand-in script. The fixture supplies the address and route directly, so the trial exercises lease validation without a DHCP exchange or wireless association.

After the lease hook records a receipt, the probe withholds the default route for three additional `STATUS` replies reporting completed association. It checks that the BLE state remains `PROVISIONING` and that the stored and published profiles remain unchanged. After installing the route, it checks that the trial saves once, preserves the former active bytes in `.prev`, publishes both Wi-Fi configuration copies and delivers `PROVISIONED` and the empty result before disconnecting.

Before reporting `IMPROV-WIFI`, the guest checks cleanup of the trial markers and temporary network setup, runs lease deconfiguration, removes the dummy interface and remounts UBIFS read-only. It verifies that writes fail, then runs the production stage 1 import and S41wifi configuration functions. Those checks verify the new SSID, retained country, private file modes and rejection of a mismatched runtime SSID before `IMPROV-PERSIST`. The boot import runs inside the same guest session.
