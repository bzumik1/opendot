# Wi-Fi recovery without a reboot

`opendot-wifi-recover` (started by `S42wifirecover`) brings `wlan0` back after a lost association and refreshes the DHCP lease afterwards, without rebooting, without restart loops and without writing any Wi-Fi configuration. It does not change `opendot-watchdogd`: the watchdog still decides on its own when a boot is unhealthy, and trials are still confirmed only from outside (PR #22).

## The bench run that showed the gap (2026-12-18, USB bench unit)

Committed slot A, image with PR #22's watchdog and `main`'s `S41wifi`, one boot (same `boot_id` throughout). The outage was simulated from the shell with `wpa_cli` for 900 s; the script itself is not in the saved logs, which hold only its three `OK` replies.

| uptime (s) | observed |
|---|---|
| 6 | `wlan0` authenticated and associated (`S41wifi`: associated after 4 s) |
| 11 | watchdog `network up` |
| 612 | watchdog `cleared fail count 1` |
| 644 | outage script started |
| 702 | watchdog `network lost` (the link check: IPv4 and default route were still present later) |
| 798–2635 | 14 reads over serial: `wpa_state=SCANNING` every time; no SSH |
| 1999 | `wpa_supplicant` (started by `S41wifi`), `udhcpc` and `dropbear` running; one network in `list_networks`, **id 1**, no flags (enabled, not temporarily disabled); `scan_results` empty (header only); the old IPv4 address and default route still on `wlan0`; the runtime `wpa_supplicant.conf` has one `network` block; `wpa_supplicant.log` ends with regulatory beacon hints only (no timestamps); the last kernel lines about `wlan0` are the association at 6 s |

### What this does and does not show

Three layers can explain it, and the logs do not decide between them:

- **Simulation.** A fresh read of a configuration file numbers its `network` blocks from 0, so a single block with id 1 after a `reconfigure` of that file is unexpected; it fits a network added over the control interface (`add_network`, `set_network`, `enable_network`) better, which would also give three `OK` lines. A disconnect requested by `wpa_supplicant` (`reconfigure`, `remove_network`, `disconnect`) normally makes mac80211 log `wlan0: deauthenticating from … by local choice`, and no such line was in the filtered kernel log. So the exact sequence the script ran, and whether the network it restored carried the same key management and passphrase, is not known.
- **Driver.** Whatever the configuration, a working scan lists every access point in range, and the bench is in range of several. An empty `scan_results` more than 400 s after the restore means no scan had completed in the last few minutes (`wpa_supplicant` drops entries not seen for 180 s). That points at scans that never finish or are refused in `mt76`/`mt7663s` (hardware scan offload) or in `wpa_supplicant`'s scan scheduling, but it was not measured: `CTRL-EVENT-SCAN-*` lines go only to the control interface, and `iw` is not in the image.
- **Service (certain).** Nothing in OpenDot reacts: `S41wifi` starts `wpa_supplicant` and `udhcpc` once, `udhcpc` keeps the old lease, and PR #22's watchdog keeps feeding on local liveness by design (#15) and only reboots once after 3600 s without the network. Whatever the first cause, the unit stays unreachable for an hour.

The recovery below is built for the third point and is useful for the first two whatever the answer; the measurement plan at the end decides between them.

## Design

The supervisor checks every 15 s. It acts only when `S41wifi`'s connect step has finished, and never while `wlan0` is associated except for DHCP signals.

**Classes** (from `wpa_cli status`, `scan_results`, `list_networks`):

| class | meaning | action |
|---|---|---|
| `associated` | `wpa_state=COMPLETED` | DHCP checks only |
| `ap-missing` | scan results present, no configured network among them | none: an access-point or router outage is not a fault of the unit (#15) |
| `no-association` | a configured network is visible, no association | ladder |
| `no-scan` | no scan results at all | ladder |
| `no-answer` | `wpa_supplicant` runs but does not answer (10 s limit) | ladder, restart rungs only |
| `daemon-missing` | `wpa_supplicant` or `udhcpc` not running | none: the watchdog owns this case |
| `starting` | `S41wifi` connect still running | none |

**Ladder** (time since the class first became actionable; one action per check; `ap-missing` resets the time):

| after | action |
|---|---|
| 60 s | `wpa_cli scan` (the reply, `OK` or `FAIL-BUSY`, is logged: a busy reply that persists points at a stuck scan) |
| 120 s | `wpa_cli reassociate` |
| 300 s | `ip link set wlan0 down`, 2 s, `up`, `wpa_cli reassociate` (an interface down makes mac80211 cancel a pending hardware scan) |
| 600 s | restart `wpa_supplicant` from the existing `/run/wifi/wpa_supplicant.conf`, with `S41wifi`'s command line; then again after 30 min and after another 60 min |

At most 3 `wpa_supplicant` restarts per episode (until `associated` again) and 6 per boot; afterwards it only watches and logs. A restart stops the old process by its PID file (checked against `/proc/<pid>/comm`), waits up to 10 s, and starts a new one only when the old one is gone; it refuses when the runtime file has no `network` block. `udhcpc` is never stopped, so the watchdog's 60 s tolerance is never at risk from the gap of about a second.

**DHCP.** When `wlan0` becomes associated again after any disassociated check, `udhcpc` gets `SIGUSR1` (renew) once, so a lease from before the outage is confirmed or replaced. While associated without a usable lease (IPv4 address, default route on `wlan0`, and the gateway answering ARP when BusyBox `arping` exists): `SIGUSR1` after 60 s, `SIGUSR2` + `SIGUSR1` (release and discover) after 180 s, then `SIGUSR1` every 30 min.

**What it never does:** reboot, reload or unbind the driver, write `/etc/wpa_supplicant/wpa_supplicant.conf` or the runtime copy, use `set_network`, `add_network`, `remove_network`, `reconfigure` or `save_config`, start a second `udhcpc`, restart a daemon that died on its own, or touch `/run/opendot/reachable`.

**Watchdog and trials.** Unchanged. The watchdog's checks (`wlan0` exists, `wpa_supplicant` and `udhcpc` run, port 22 listens) stay true during every rung except the instant of a `wpa_supplicant` restart, well inside its 60 s tolerance. PR #22's one reboot after 3600 s of lost network stays the last resort; the ladder's last automatic restart is at 40 min. A trial boot still needs the remote confirmation; recovery can only make that confirmation possible, never create it.

**Hold.** `touch /run/wifi/recover-hold` turns every action into a logged `hold: would …`; removing the file resumes. It is on tmpfs, so a reboot clears it. A measurement that needs Wi-Fi left exactly as it is creates it first.

**Logs.** Class changes and actions go to the kernel log (`wifi-recover: …`) and `/run/wifi/recover.log`, with the uptime. They carry counts and states only: no SSID, BSSID, MAC or IP address. `opendot-wifi-recover diag` prints a redacted, read-only snapshot (class state, daemons, `operstate`/`carrier`/`carrier_changes`, `wpa_state`, network ids and flags, scan count, whether a configured network is visible, IPv4/route/gateway yes or no, the last lines of the recovery, `wpa_supplicant` and `udhcpc` logs, filtered kernel lines) for the serial console or SSH.

## Compared with WallView

WallView's health supervisor (`docs/wallview-os.md`, "Unattended recovery") solved the same problem on an RTL8723DS: classes `ok` / `fast` / `ap-missing` / `slow`, a network restart after 3 min and then every 30 min, an SDIO unbind and bind after 8 min for the fast class, nothing for `ap-missing`, every probe with a time limit (its `iw` can hang with the driver), a hold while the panel lock is held, and reboots only from the supervisor with long, growing delays. OpenDot takes the classes, the `ap-missing` rule, the time limits, the hold and the backoff. It leaves out the SDIO reset and the reboots: there is no evidence yet that the `mt7663s` needs a reset, and the reboot policy belongs to the watchdog and Design A (#15, #22). If the measurements below show that only a driver reset helps, that is a separate PR with its own review.

## Measurement plan for the bench (not run)

Goal: tell simulation, driver and service apart. USB bench unit only, never `echo1`. Under the Echo lock, with `Start`/`Done` in #1. Way back for every step: `/run/wifi/recover-hold` and everything else is tmpfs, so a reboot (`reboot`, or the watchdog's own after 3600 s) restores the image's behaviour; the image under test changes no flash.

1. **Record the simulation exactly.** Put the outage commands into a script file on the unit (`/tmp/outage.sh`) and save it next to the logs; log each command with its reply and `cut -d. -f1 /proc/uptime`. Use one of two methods per run, never mixed:
   - *A, configuration outage:* `wpa_cli disable_network <id>`, sleep 900, `wpa_cli enable_network <id>`. Nothing is re-read or re-added, so the network keeps its id and its credentials.
   - *B, real outage:* switch the access point's radio off for 900 s (Jakub). No command on the unit at all.
2. **Before the outage**, with `/run/wifi/recover-hold` present: `opendot-wifi-recover diag > /tmp/diag-0.txt`, `wpa_cli -p /run/wpa_supplicant -i wlan0 list_networks` (id), `dmesg | wc -l`.
3. **During and after**, every 60 s from the serial console: `opendot-wifi-recover diag > /tmp/diag-<uptime>.txt`, plus `wpa_cli -p /run/wpa_supplicant -i wlan0 scan` and its reply, then 10 s later the scan count. Before step 1, run `wpa_cli -p /run/wpa_supplicant -i wlan0 log_level DEBUG` once, so the scan triggers and their failures reach `wpa_supplicant.log`; that log then names the network, so only `diag` output (redacted) leaves the unit, and the raw log stays on it. Save the full kernel log of the run as `dmesg | opendot-wifi-recover redact > /tmp/dmesg.txt`, to see whether mac80211 logs a deauthentication at the start of the outage.
4. **Decide, 300 s after the restore, still under hold:**
   - scan replies `OK` and results include other networks, ours absent or not associating → the configuration in memory is the cause: compare `wpa_cli get_network <id> key_mgmt` and whether `psk` is set (`*`) with step 2. With method A this points at a supplicant bug; with the id-1 pattern of the first run it points at the simulation.
   - scan replies `FAIL-BUSY` repeatedly, or `OK` but the count stays 0 while other access points are in range → driver or scan scheduling: run `ip link set wlan0 down; sleep 2; ip link set wlan0 up` and scan again; if still 0, `kill` the PID in `/run/wifi/wpa_supplicant.pid` and start it with `S41wifi`'s line; if still 0, the driver is stuck (record `dmesg | grep -iE 'mt76|mt7663|mmc|sdio' | tail -40`) and the unit is rebooted.
   - associated but no SSH → DHCP or the old lease: `kill -USR1` the PID in `/run/wifi/udhcpc.pid` and check the lease.
5. **Then the same run without the hold** (remove `/run/wifi/recover-hold` before the outage) to verify the recovery itself, below.

## Verification plan for this PR

Offline (CI, `tools/test-wifi-recover.sh` under `dash` and BusyBox `ash`, `shellcheck`): healthy, the bench case (`no-scan` with the old lease), recovery at each rung, an access-point outage of 2 h without any action and a single renew afterwards, a visible network that does not associate, a stale lease and a missing lease, `S41wifi` still connecting, the hold, a missing daemon, a hung `wpa_supplicant`, one that does not stop, the per-boot cap, a redacted `diag`; every case also checks that nothing reboots or reloads the driver, no `udhcpc` is started, the runtime configuration is byte-identical and no SSID or address reaches the logs.

On the bench, after the measurement above and Jakub's approval to install an image with this PR into the inactive slot (trial, then commit, as PR #20 did):

1. Normal boot: `wifi-recover: state associated` once, nothing else in 30 min; watchdog `alive` and `cleared fail count` as before.
2. Method A for 900 s: `ap-missing` is not expected (the access point is still there): `no-association` or `no-scan`, the ladder in the order above, association back within one rung after `enable_network`, one `renewing the lease after reassociation`, SSH back. Record which rung brought it back.
3. Method B for 900 s: `ap-missing` and no action for the whole outage; association by `wpa_supplicant` alone after the radio returns, one renew, SSH back.
4. Method B for 70 min: no action during the outage, PR #22's watchdog reboots once at 3600 s as before (`network lost for 3600 s, rebooting once`), slot unchanged, `FAIL_COUNT` handling as in PR #22.
5. A trial boot of the same image still needs the remote confirmation within 300 s.

Only after these pass on the bench is the image a candidate for `echo1`, which needs its own review as a change that can cut the only remote path.
