# Wi-Fi recovery without a reboot

The `S42wifirecover` and `opendot-wifi-recover` scripts are licensed under GPL-2.0-only.

`opendot-wifi-recover` (started by `S42wifirecover`) brings `wlan0` back after a lost association and refreshes the DHCP lease afterwards, without rebooting, without restart loops and without writing any Wi-Fi configuration. It does not change `opendot-watchdogd`.

**Watchdog dependency.** PR #22 changed committed boots to feed the watchdog on local liveness. After the network has been up and then gone for 3600 s the supervisor requests an orderly reboot. At run time the supervisor checks that the running `opendot-watchdogd` carries PR #22's message `network lost for … s, rebooting once` (read from `/proc/<pid>/exe`); without it, it only logs (`watchdog with AP-independent feeding (PR #22) not found; observing only`).

## The bench runs (2026-12-18, USB bench unit)

### c1: the gap

Committed slot A, image with PR #22's watchdog and `main`'s `S41wifi`, one boot (same `boot_id` throughout). The outage was simulated by `out-watchdog/c1.sh` (outside the repository), lines 16–19, run on the unit with `nohup`:

```
wpa_cli -p /run/wpa_supplicant -i wlan0 set_network 0 ssid '"opendot-absent-ap"'
wpa_cli -p /run/wpa_supplicant -i wlan0 reassociate
sleep 900
wpa_cli -p /run/wpa_supplicant -i wlan0 reconfigure
```

The three `OK` lines of its log are these three commands. The access point stayed on the whole time: the outage was a change of the network's SSID in `wpa_supplicant`'s memory, undone by re-reading `/run/wifi/wpa_supplicant.conf`.

| uptime (s) | observed |
|---|---|
| 6 | `wlan0` authenticated and associated (`S41wifi`: associated after 4 s) |
| 11 | watchdog `network up` |
| 612 | watchdog `cleared fail count 1` |
| 644 | outage script started |
| 702 | watchdog `network lost` (the link check; IPv4 and default route were still present later) |
| about 1544 | `reconfigure` (644 + 900, from the script; not logged with a time) |
| 798–2635 | 14 reads over serial: `wpa_state=SCANNING` every time; no SSH |
| 1999 | `wpa_supplicant` (started by `S41wifi`), `udhcpc` and `dropbear` running; one network in `list_networks`, id 1, no flags (enabled, not temporarily disabled); `scan_results` empty (header only); the old IPv4 address and default route still on `wlan0`; the runtime file has one `network` block; `wpa_supplicant.log` ends with regulatory beacon hints only (no timestamps); the last kernel lines about `wlan0` are the association at 6 s |

### netlost: the watchdog's last resort

The same boot was left alone (read-only serial checks, `out-watchdog/netlost.sh`). `wpa_state` stayed `SCANNING` until the reset. At 4305.79 s PR #22's watchdog logged `network lost for 3600 s, rebooting once` (3604 s after `network lost`) and rebooted once in a controlled way. The next boot: slot A, `reason=normal`, `trial=0`, `fc=0`, `seq=7`, `network up` at 11 s, SSH working. Two different measures of the way back:

- **Mac wall clock, USB gadget gone → SSH confirmed:** 37 s (00:43:25–00:44:02). This includes the reset, BL2, U-Boot, kernel start, Wi-Fi and the SSH poll interval.
- **Linux uptime when SSH was confirmed:** 27.97 s. This counts only from the kernel's start in the new boot.

So without recovery the unit is unreachable for about an hour per stuck outage, and then comes back by itself.

### What this does and does not show

- **Simulation.** Known exactly (above). It changed only memory, so anything that re-reads the file ends it: `reconfigure` at 900 s, or a `wpa_supplicant` restart at any time. A recovery that restarts `wpa_supplicant` during such a simulation would end the outage early and look like a success. Two observations remain unexplained: the restored network has id 1, although a re-read of a single-block file is expected to number it 0; and the filtered kernel log has no mac80211 `deauthenticating from … by local choice` line, which a disconnect requested by `wpa_supplicant` normally produces. Neither is needed for the conclusion below.
- **Driver or scan path.** After `reconfigure` the right network was in memory and enabled, so the configuration no longer explains the failure. Whatever the configuration, a working scan lists every access point in range, and the bench is in range of several. An empty `scan_results` 450 s and more after `reconfigure` means no scan had completed in the last few minutes (`wpa_supplicant` drops entries not seen for 180 s). That points at scans that never finish or are refused (`mt76`/`mt7663s` hardware scan offload, or `wpa_supplicant`'s scan scheduling), but it was not measured: `CTRL-EVENT-SCAN-*` lines go only to the control interface, and `iw` is not in the image.
- **Service (certain).** Nothing in OpenDot reacts: `S41wifi` starts `wpa_supplicant` and `udhcpc` once, `udhcpc` keeps the old lease, and PR #22's watchdog keeps feeding on local liveness by design (#15) until its one reboot after 3600 s.

## Design

The supervisor checks every 15 s. It acts only when `S41wifi`'s connect step has finished, PR #22's watchdog is running, and `/run/wifi/recover-hold` does not exist. While `wlan0` is associated, it only sends DHCP signals.

**Every external command is bounded.** BusyBox in the current images has no `timeout`, so `bounded` runs the command in the background, writes its output and exit code to files under `/run/wifi`, polls with `sleep 0.1` (or `sleep 1` where BusyBox has no fractional sleep) against `date +%s`, and on the limit kills it with `SIGKILL` and abandons it. A command stuck in the kernel cannot block the supervisor, because nothing waits on a pipe from it. Limits: 10 s for `wpa_cli`, `ip` and the like, 6 s for `arping`, 5 s for each `wpa_supplicant -B` start. A timeout is logged (`timeout after 10 s: wpa_cli …`).

**Classes** (from `wpa_cli status`, `list_networks`, `scan_results` and the replies to the supervisor's own scan requests):

| class | meaning | actions |
|---|---|---|
| `associated` | `wpa_state=COMPLETED` | DHCP checks only |
| `stopped` | `INACTIVE`, `DISCONNECTED`, `INTERFACE_DISABLED`, or every network `[DISABLED]` | none: someone turned it off on purpose |
| `ap-missing` | scan results present, no configured network among them | none: an access-point or router outage is not a fault of the unit (#15) |
| `no-association` | a configured network is visible, no association | reassociate, link cycle, restart |
| `no-scan` | no scan results, too early to say why | scan requests, reassociate, link cycle |
| `scan-stuck` | no scan results and the last 2 scan requests answered `FAIL-BUSY` | scan requests, reassociate, link cycle, restart |
| `no-aps` | no scan results although a scan request was accepted (`OK`): no access point in range, or a deaf radio | scan requests, link cycle; no reassociation, no restart |
| `no-answer` | `wpa_supplicant` runs but `status` does not answer within 10 s | restart only |
| `daemon-missing` | `wpa_supplicant` or `udhcpc` not running | none: the watchdog owns this case |
| `starting` | `S41wifi` connect still running | none |

**Repeated, bounded actions** (time since the class first became actionable; `ap-missing` and `stopped` reset it; one action per check; priority as listed):

| action | first | then | cap |
|---|---|---|---|
| restart `wpa_supplicant` | 600 s | every 900 s | 3 per episode, 6 per boot |
| `ip link set wlan0 down`, 2 s, `up`, `wpa_cli reassociate` | 300 s | every 300 s | 12 per episode |
| `wpa_cli reassociate` | 120 s | every 300 s | none (no-op cost) |
| `wpa_cli scan` (reply logged: `OK` or `FAIL-BUSY`) | 60 s | every 60 s | none (no-op cost) |

Before bringing the interface down, the supervisor records a pending restoration in the state file. If bringing it up fails, it retries on later checks even if the supplicant now reports `INTERFACE_DISABLED`. A hold defers that retry. An interface disabled independently of a cycle stays disabled.

An episode ends when `wlan0` is associated again. Because the cheap actions repeat, a radio that comes back during a long outage is retried within 300 s at the latest, even after the restart budget is spent: in the offline test of the bench case, an access point returning 900 s into a stuck scan is associated again 300 s later. PR #22's reboot after 3600 s stays the last resort.

**Restarts.** A restart is skipped, and logged with its reason, when:
- `wpa_supplicant` is not installed;
- the runtime file has no `network` block;
- `wpa_supplicant` is not running;
- the networks in memory differ from `/run/wifi/wpa_supplicant.conf` in number, quoted SSIDs or `[DISABLED]` flags.

The comparison pairs each unique quoted SSID with its disabled flag. Duplicate or unsupported entries prevent a restart. If status stops responding, the supervisor requires a match at its last successful status check. This protects changes it has already observed. A runtime change made after that check can still be lost on restart. A hold is needed before changing runtime settings. Otherwise the old process is stopped by its PID file (checked against `/proc/<pid>/comm`), awaited for up to 10 s, and a new one is started from the unchanged runtime file with `S41wifi`'s command line. Up to 3 attempts are made, each bounded to 5 s plus 1 s for its PID file, so `wpa_supplicant` is missing for at most about 20 s (the bounded polls add up to a second per attempt). That is inside the watchdog's 60 s tolerance with its 5 s checks. `udhcpc` is never stopped.

**Remaining risk of a restart.** If all three starts fail, `wpa_supplicant` is missing; PR #22's watchdog stops feeding 60 s later and the hardware watchdog resets the unit. The supervisor logs this to the kernel log (and so to pstore), spends the boot's restart budget so it never tries again in that boot, and does not try to start `wpa_supplicant` itself any further, because that would weaken the watchdog's check. Such a reset counts as a failed boot for Design A (`FAIL_COUNT` + 1, cleared after 600 s with the network up in a later boot). It needs a stuck Wi-Fi episode of at least 600 s and a `wpa_supplicant` that then cannot start, a state in which the unit is unreachable anyway. If it repeats on every boot, Design A falls back to the other slot, which is the intended outcome for a slot whose `wpa_supplicant` cannot start.

**DHCP.** When `wlan0` becomes associated again after a disassociated check, `udhcpc` gets `SIGUSR1` (renew) once, so a lease from before the outage is confirmed or replaced and a default route removed by a link cycle comes back. While associated without a usable lease (IPv4 address, default route on `wlan0`, and the gateway answering ARP when BusyBox `arping` exists): `SIGUSR1` after 60 s, `SIGUSR2` after 180 s and `SIGUSR1` on the next check (release and discover in separate steps so both signals are not pending together), then `SIGUSR1` every 30 min.

**What it never does:** reboot, reload or unbind the driver, write `/etc/wpa_supplicant/wpa_supplicant.conf` or the runtime copy, use `set_network`, `add_network`, `remove_network`, `enable_network`, `disable_network`, `reconfigure` or `save_config`, start a second `udhcpc`, restart a daemon that died on its own, or touch `/run/opendot/reachable`.

**Watchdog and trials.** Unchanged. The watchdog's checks stay true during every action except a `wpa_supplicant` restart (at most about 20 s, above). A trial boot still needs the remote confirmation; recovery can only make that confirmation possible, never create it.

**Hold.** `touch /run/wifi/recover-hold` turns every action into a logged `hold: would …`. The hold does not spend the restart budget. It is on tmpfs, so a reboot clears it.

**Logs.** Class changes (with `wpa_state` and the scan count) and actions go to the kernel log (`wifi-recover: …`) and `/run/wifi/recover.log`, with the uptime. They carry no SSID, BSSID, MAC or IP address. `opendot-wifi-recover diag` prints a redacted, read-only snapshot. It covers:
- the watchdog marker, the class state and the daemons;
- `operstate`, `carrier` and `carrier_changes`;
- `wpa_state`, the network ids and flags, and whether memory matches the file;
- the scan count, and whether a configured network is visible;
- IPv4, route and gateway as yes or no;
- the last lines of the logs, and filtered kernel lines.

`opendot-wifi-recover redact` filters any log the same way.

## Compared with WallView

WallView's health supervisor (`docs/wallview-os.md`, "Unattended recovery") solved the same problem on an RTL8723DS. It has the classes `ok`, `fast`, `ap-missing` and `slow`. It restarts the network after 3 min and then every 30 min, and does an SDIO unbind and bind after 8 min for the fast class. It does nothing for `ap-missing`. Every probe has a time limit (its `iw` can hang with the driver). It holds while the panel lock is held, and reboots only from the supervisor, with long, growing delays.

OpenDot takes the classes, the `ap-missing` rule, the time limits with abandoned probes, the hold and the bounded repetition. It leaves out the SDIO reset and the reboots: there is no evidence yet that the `mt7663s` needs a reset, and the reboot policy belongs to the watchdog and Design A (#15, #22). If the bench shows that only a driver reset helps, that is a separate PR with its own review.

## Verification

Offline, in CI and locally, `tools/test-wifi-recover.sh` runs under `dash`, BusyBox `ash` and `bash`, with `shellcheck`. Its stubs:
- `ip link set wlan0 down` removes the default route as the kernel does;
- `udhcpc` restores it only on an ACK;
- `wpa_cli` and `ip` can hang for real.

The cases:
- a healthy link;
- the bench case: a stuck scan from the start of the outage;
- a stuck scan whose access point returns at 900 s;
- empty air;
- a 2 h access-point outage;
- a visible network that does not associate;
- the c1 simulation, a known runtime change followed by a silent supplicant, and disabled flags swapped between two networks (no restart);
- a failed link restoration and a retry after the hold clears;
- a file-swap simulation (restarts allowed, the outage survives them);
- a disabled or disconnected network, and an interface taken down;
- three failed starts, and a `wpa_supplicant` that does not stop;
- the watchdog from `main`;
- a link cycle that drops the route followed by a lost ACK;
- a stale lease;
- `S41wifi` still connecting, the hold, a missing daemon, a `wpa_supplicant` that does not answer;
- really hanging `wpa_cli` and `ip`, in real time;
- the per-boot cap;
- a redacted `diag`.

Every case also checks:
- nothing reboots or reloads the driver;
- no `udhcpc` is started;
- the runtime configuration is byte-identical;
- no configuration command is sent;
- no SSID or address reaches the logs;
- no temporary file is left behind.

The bench trial from RAM on the existing boot is a separate, reviewed procedure outside the repository, pinned to this PR's head. It uses a file-swap simulation, so a restart cannot end the outage early. It checks a full 900 s without the network, then after the return:
- an unchanged `boot_id`;
- association;
- a fresh lease;
- SSH.

Installing the image on `echo1` needs its own review as a change that can cut the only remote path.
