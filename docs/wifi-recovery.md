# Wi-Fi recovery without a reboot

`opendot-wifi-recover` (started by `S42wifirecover`) brings `wlan0` back after a lost association and refreshes the DHCP lease afterwards, without rebooting, without restart loops and without writing any Wi-Fi configuration. It does not change `opendot-watchdogd`.

**Watchdog dependency.** This tree includes the local-liveness policy introduced at `408de10` (PR #22). Committed boots monitor the interface, supplicant, DHCP client and SSH listener. One check in this boot that found the network flag true arms the watchdog's restart rule. If later checks then find the flag false for 3600 seconds in a row and the feed policy is true in that check, the watchdog syncs and requests a restart. The flag is a local sample and not proof of connectivity. A boot that never saw it true makes no request. A check with the flag true clears the timer and a later loss starts a new hour, so a boot is not limited to one request and one restart per outage is not guaranteed. If the kernel refuses a request, `6ab6b90` logs the errno and waits another 3600 seconds from the return of the call before asking again, while the previous supervisor repeated the request every five seconds in a lab run. See [Design A](mainline-uboot.md#55-u-boot-boot-decision). At `a4838b5` the older watchdog applied a 60-second tolerance to lost network health. At run time the supervisor searches the executable of the running `opendot-watchdogd` (`/proc/<pid>/exe`) for the text `network lost for`. A match shows only that the string is in the binary, so it does not identify PR #22, the full message `network lost for … s, rebooting once` or the retry rule above. Without a match it only logs (`watchdog with AP-independent feeding (PR #22) not found; observing only`).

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

The same boot was left alone (read-only serial checks, `out-watchdog/netlost.sh`). `wpa_state` stayed `SCANNING` until the reset. At 4305.79 s PR #22's watchdog logged `network lost for 3600 s, rebooting once` (3604 s after `network lost`) and rebooted once in a controlled way, so the kernel accepted the request. That bench build predates the one-hour wait after a refused request (`6ab6b90`). The next boot: slot A, `reason=normal`, `trial=0`, `fc=0`, `seq=7`, `network up` at 11 s, SSH working. Two different measures of the way back:

- **Mac wall clock, USB gadget gone → SSH confirmed:** 37 s (00:43:25–00:44:02). This includes the reset, BL2, U-Boot, kernel start, Wi-Fi and the SSH poll interval.
- **Linux uptime when SSH was confirmed:** 27.97 s. This counts only from the kernel's start in the new boot.

So in this run, without recovery, the unit was unreachable for about an hour and then came back by itself. That needed the network flag to have been true earlier in the boot and the kernel to accept the request.

### What this does and does not show

- **Simulation.** Known exactly (above). It changed only memory, so anything that re-reads the file ends it: `reconfigure` at 900 s, or a `wpa_supplicant` restart at any time. A recovery that restarts `wpa_supplicant` during such a simulation would end the outage early and look like a success. Two observations remain unexplained: the restored network has id 1, although a re-read of a single-block file is expected to number it 0; and the filtered kernel log has no mac80211 `deauthenticating from … by local choice` line, which a disconnect requested by `wpa_supplicant` normally produces. Neither is needed for the conclusion below.
- **Driver or scan path.** After `reconfigure` the right network was in memory and enabled, so the configuration no longer explains the failure. Whatever the configuration, a working scan lists every access point in range, and the bench is in range of several. An empty `scan_results` 450 s and more after `reconfigure` means no scan had completed in the last few minutes (`wpa_supplicant` drops entries not seen for 180 s). That points at scans that never finish or are refused (`mt76`/`mt7663s` hardware scan offload, or `wpa_supplicant`'s scan scheduling), but it was not measured: `CTRL-EVENT-SCAN-*` lines go only to the control interface, and `iw` is not in the image.
- **Service in the recorded bench build.** That image lacked the recovery supervisor. `S41wifi` starts `wpa_supplicant` and `udhcpc` once, `udhcpc` keeps the old lease, and PR #22's watchdog keeps feeding on local liveness by design (#15). Its restart request came after 3600 s with the network flag lost.

## Design

The supervisor checks every 15 s. It acts only when `S41wifi`'s connect step has finished, PR #22's watchdog is running, and `/run/wifi/recover-hold` does not exist. While `wlan0` is associated, it only sends DHCP signals.

**Every command that talks to a daemon or the network is bounded.** BusyBox in the current images has no `timeout`, so `bounded` runs the command in the background, writes its output and exit code to files under `/run/wifi`, polls with `sleep 0.1` (or `sleep 1` where BusyBox has no fractional sleep) against `date +%s`, and on the limit kills it with `SIGKILL` and abandons it. A command stuck in the kernel cannot block the supervisor, because nothing waits on a pipe from it. The file tools (`find`, `grep`, `tr`, `awk` and the like) run without a limit, so ordinary recovery reads the runtime file only if `find` has just seen a regular file of at most 65536 bytes. If a pipe takes its place between this check and the read, the read can still block the supervisor. This was so in `v1.0-candidate` too, which had no such check. Limits: 10 s for `wpa_cli`, `ip` and the like, 6 s for `arping`, 5 s for each `wpa_supplicant -B` start. A timeout is logged (`timeout after 10 s: wpa_cli …`).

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
| `no-answer` | `wpa_supplicant` runs but the reply to `status` has no `wpa_state` within 10 s: no reply, or one such as `FAIL` | restart only, after a comparison of memory and file, with one exception per episode (see **Restarts**) |
| `daemon-missing` | `wpa_supplicant` or `udhcpc` not running | none: the watchdog owns this case |
| `starting` | `S41wifi` connect still running | none |

**Repeated, bounded actions** (time since the class first became actionable; `ap-missing` and `stopped` reset it; one action per check; priority as listed):

| action | first | then | cap |
|---|---|---|---|
| restart `wpa_supplicant` (unless skipped, see **Restarts**) | 600 s | every 900 s | 3 per episode, 6 per boot |
| `ip link set wlan0 down`, 2 s, `up` (up to 3 attempts, see "Link cycles"), `wpa_cli reassociate` | 300 s | every 300 s | 12 per episode |
| `wpa_cli reassociate` | 120 s | every 300 s | none (no-op cost) |
| `wpa_cli scan` (reply logged: `OK` or `FAIL-BUSY`) | 60 s | every 60 s | none (no-op cost) |

An episode ends when `wlan0` is associated again. Because the cheap actions repeat, a radio that comes back during a long outage is retried within 300 s at the latest, even after the restart budget is spent: in the offline test of the bench case, an access point returning 900 s into a stuck scan is associated again 300 s later. PR #22's restart request after 3600 s with the network flag lost stays the last resort. It needs the flag to have been true earlier in the boot.

**Link cycles.** A failed `up` after the supervisor's own `down` leaves `wpa_state=INTERFACE_DISABLED`. That is class `stopped`, which the supervisor never touches, so before this rule one transient error kept the unit offline until PR #22's reboot after 3600 s. The supervisor therefore owns the `down` it made until the link is up again, and class `stopped` keeps its meaning for everyone else's.

- *Before.* A cycle starts only if `flags` in sysfs shows the interface up. `S41wifi` must not be connecting, and no earlier cycle may be unfinished. The supervisor, the `ifindex` and the uptime are recorded in `/run/wifi/link-restore` before the `down`.
- *Every call is judged by its effect.* A `down` that times out or is killed counts as ours if the interface is down afterwards. A `down` that the kernel refuses (any other exit code) is not ours, whatever the interface looks like. An `up` that reports an error but worked is a success. An `up` that succeeded while the interface is down again means someone else took it down: it stays down.
- *Attempts.* `up` is tried 3 times in the cycle with 1 s between the attempts, then once at each later check until 120 s after the `down`. Then the record is dropped, the end is logged, and the watchdog's 3600 s remain. A check that retries the `up` does nothing else.
- *Calls stuck in the kernel.* After the 10 s limit the killed `ip` gets 2 s to exit. If a `down` is still running and the interface is still up, it may take effect later: it is watched for up to 600 s, no new cycle starts, and a late `down` is undone under the same rules. If an `up` is still running, the attempts stop until the next check.
- *Left alone.* The record is dropped without an `up` if the `ifindex` changed, `S41wifi` is connecting (it raises the link itself), or `wpa_supplicant` is gone (`S41wifi stop`, or the watchdog's case).
- *Hold and disabled networks.* A hold set during a cycle does not stop the supervisor from undoing its own `down`, but it suppresses the reassociation. The same applies if every network was disabled meanwhile.
- *Signals.* `TERM`, `INT` and `HUP` during a cycle are answered after the restore; the instance then exits with 143. After a `SIGKILL` the next instance continues from the record. A record whose owner still runs is left to that owner, so `S42wifirecover restart` does not make two instances work on the link.

**Heartbeat.** After every completed check the acting supervisor writes its PID and the uptime to `/run/wifi/recover.beat` (written as `.new` and renamed). A check in progress writes nothing. Tools that watch the supervisor read this file, not the time of `recover.state`.

A cycle takes at most about 70 s when every call hangs. The watchdog's checks (`wlan0` exists, the daemons run, port 22 listens) do not depend on the link being up.

What remains open:
- A `down` by someone else while the interface is already down by ours leaves no trace in the kernel, so it is undone with ours. To keep the interface down, stop `S42wifirecover` first, wait until `/run/wifi/link-restore` is gone, then take it down.
- The same holds for a `down` by someone else while a stuck `down` of ours is being watched, and for one that comes between the record and our own `down` if the supervisor is killed there.
- The check and the `ip` call are two steps, and `ip` addresses the interface by name; a change within these milliseconds is not seen.
- If a stuck `down` takes effect after the supervisor was stopped, or after 600 s, nothing raises the link but the watchdog's reboot.

**Restarts.** A restart is skipped, and logged with its reason, when:
- `wpa_supplicant` is not installed;
- the runtime file is not a readable regular file of at most 65536 bytes, such as a pipe or a link. It is not opened then; `find` checks this from the file's metadata. The limit applies to the file that `S41wifi` writes, the stored networks together with the fallback of the earlier system, so a very large fallback is refused although each stored file is at most 64 KiB. This check belongs to ordinary recovery, not to a pending Improv restoration (below);
- the runtime file has no `network` block;
- `wpa_supplicant` is not running;
- the networks in memory differ from `/run/wifi/wpa_supplicant.conf`, compared as below;
- the networks in memory cannot be read (`list_networks` fails, times out or replies without its header line, for example with `FAIL`), except as below;
- the list of networks in memory may be cut (below);
- the runtime file is not fully understood (below), while `wpa_supplicant` answers;
- the restart cannot be recorded in the supervisor's state file. Nothing is counted then, the other steps of the table get their turn in the same check, and the restart is tried again at the next check.

*What is compared.* `list_networks` prints the networks in the order of the file, and a network added at run time comes last. Row n of the list must have the same SSID and the same `[DISABLED]` flag as the n-th `network` block of the file, and both must have the same number of networks. Two networks with one SSID are therefore told apart by their position. Nothing else is compared: a change at run time of only the credentials, the priority or another option of a network is not seen, and a restart undoes it. The comparison has to succeed afresh before every restart; an earlier result is not kept.

*How the file is read.* Only a file that is fully understood can match, and while `wpa_supplicant` answers, only a match permits a restart. Understood means exactly the forms that the image writes itself and a few plain fields beside them, checked on the raw bytes:
- no control character other than a tab anywhere, so no NUL and no carriage return, also not in a comment, no line above 510 bytes and no value above 65;
- each line is empty, a comment on a line of its own, `network={`, `}` or `name=value`. Spaces and tabs may only stand before it. A comment after a value or a brace is not understood;
- outside the blocks: `ctrl_interface=DIR=` with the directory of the supervisor's own control socket, which is required, `update_config=0` and `country=` with two capital letters;
- in a `network` block: exactly one `ssid`, as `"text"` or hexadecimal with 1 to 32 bytes, and at most one of each of these: `psk` as `"text"` or 64 hexadecimal digits; `key_mgmt` with `NONE`, `WPA-PSK`, `SAE` or the last two together; `proto` with `RSN` and `WPA`; `pairwise` and `group` with `CCMP` and `TKIP`; `scan_ssid` and `disabled` with `0` or `1`; `mode=0`; `ieee80211w` with `0` to `2`; `max_oper_chwidth` with `0` to `3`; `priority` as a decimal number without a leading zero or a plus sign, from -2147483648 to 2147483647;
- no name twice, neither in a block nor outside the blocks.

The whole file has to be read. The exit status of the reader is checked before anything is compared, and a reader that ends with an error or by a signal makes the file count as not understood, as does a comparison that fails itself. The file and the list then reach `awk` as two separate environment variables, not as one stream, so nothing in the file can pass for the list or for an end mark.

No failure on the side of the file counts as silence of `wpa_supplicant`. At a due restart `list_networks` is asked before the file is looked at, and if it answers with a readable list, the silence starts again, whatever is wrong with the file. A pending Improv restoration does not ask the list; if the runtime file is then missing, unreadable or empty, the silence starts again as well.

`S41wifi` gives the fallback networks a priority one below the lowest of the others. With a stored priority of -2147483648 the result depends on the `awk`: GNU awk writes -2147483649, which is not understood, and BusyBox awk 1.37.0, as in the image, writes -2147483648, which is.

Quotes inside a quoted value are understood only if the value has no `#`. `max_oper_chwidth` is on the list because the stored configuration can come from Fire OS, whose blocks carry it. SSIDs are compared in the escaped form that `list_networks` prints.

*What this costs.* `S41wifi` copies the `network` blocks of the stored configuration as they are, so one other line in a stored block makes the whole file one that is not understood, although `wpa_supplicant` loads it: another field such as `bssid`, `id_str`, `freq_list`, `sae_password` or `wep_key0`, a comment after a value, Windows line ends, a space at the end of a line, `disabled=2`, or a `cred` or `blob` block. On such a device `wpa_supplicant` is not restarted while it answers. This is what a device with a stuck scan (class `scan-stuck`) gets then; the other classes get fewer of these steps, as listed under **Classes**. It is compared with `v1.0-candidate`, which compared only the names and the number of disabled networks and ignored every other line:

| | `v1.0-candidate` | file not understood |
|---|---|---|
| scan requests | from 60 s | the same |
| reassociation | from 120 s | the same |
| link cycle | from 300 s, up to 12 per episode | the same |
| restart of `wpa_supplicant` | from 600 s, then 900 s apart, up to 3 per episode | never |
| the watchdog's restart, network flag true once in this boot | about 3600 s after the loss | the same |
| the watchdog's restart, network flag never true in this boot | never | never |

The worst case is the last row together with the fourth: a device with a stuck scan that has not been on the network since this boot, and whose file has another unlisted line, gets only scan requests, reassociations and link cycles, never a restart of `wpa_supplicant` and never a restart by the watchdog, until its power is cut. These times come from reading the code, not from a run on a device. No Fire OS file with a saved network has been seen; the one on the bench unit had no `network` block. There is also no evidence of an outage that a restart ended and link cycles did not: the one stuck scan on the bench came after a connection and ended with the watchdog's restart after 3600 s.

`diag` shows `the runtime file is not fully understood` for such a file, and each due restart that is refused for it logs the same text. Storing the network again in the plain form, for example with Improv, makes the file understood at once. It lasts only if the configuration of the earlier system also has only understood lines: stage 1 keeps that one as the fallback, and `S41wifi` adds its networks again at the next start. Otherwise the file is not understood again from the next start on, until the other line is removed from the earlier system's file too.

Two tests compare this with the real 2.11, both in `tools/improv-probe/wpa.sh`. `tools/wifi-config-cases.sh` writes 128 files with the expected answer, which `tools/test-wifi-recover.sh` also checks in every shell. `tools/improv-probe/damage.py` takes two valid files and makes 6521 different damaged variants of them, 6523 files with the originals. It drops, repeats and cuts every line, puts an open `cred` block before it, puts every listed field and four unlisted ones before it with several values, also as a second value or in place of the first, writes numbers with leading zeros, signs, spaces and out of range, puts comments with and without a NUL and longer than a line may be behind every value, cuts the file at every byte, and removes every byte, puts a NUL before it or replaces it by a NUL, a quote, a `#`, a newline or a brace. Each file is loaded and compared with five or six lists. A match is allowed only if `wpa_supplicant` loads the file and has exactly the networks of the list, a difference only if the networks are not the same, and a file with a NUL may give neither. These limits remain:
- `list_networks` leaves out every network that does not fit into its reply of 4096 bytes, without a sign of it. One row takes at most 210 bytes, so a reply of 3886 bytes or more may be cut. Unless the visible part already differs, it counts as a list that may be cut. No restart follows from it, because `wpa_supplicant` answers and the missing part may differ. With names of 12 plain characters that takes about 175 networks, with the longest escaped names about 28.

*The exception.* While `wpa_supplicant` does not answer, the restart is put off and each due attempt is logged. After 3900 s of silence, one due restart goes ahead without the comparison, under the usual spacing and budgets. It is allowed once per episode, which ends when `wlan0` associates. In ordinary recovery there is no other exception: a `wpa_supplicant` that answers is never restarted without a match. A pending Improv restoration is a separate, deliberate one, described at the end of this part. With silence there is no list to compare, so the file is not compared either. If `wpa_supplicant` is silent without a break from the boot on, it is therefore restarted after about 4200 s, and no longer after 600 s as when class `no-answer` skipped the comparison. That is the price of the guard, because a silent `wpa_supplicant` cannot tell whether its networks were changed. The reason for the exception is that the watchdog's network-loss restart after 3600 s would have discarded an in-memory change too, and that restart does not come when the network flag was never true in this boot or is still true.
- The silence has its own timer, apart from the age of the outage. It counts only checks in class `no-answer` whose starts are at most 120 s apart; how long a check itself takes is not looked at. Only checks that got `recover.lock` count. A reply to `status` with a `wpa_state`, a `list_networks` that can be read, a check in any other class or a longer gap without checks starts it again. A `wpa_supplicant` that fails one check late in a long outage is therefore not restarted.
- The silence is kept only in the memory of the running supervisor (`run`). Every check drops it before it asks `wpa_supplicant` anything and takes it up again only if the silence goes on. No file holds it, so an answer that the supervisor gets ends it whether or not the supervisor's files can be written or removed. The price is that a supervisor that starts again also starts the silence again, so this restart then comes later.
- *Open point.* Only an answer that this supervisor gets ends the silence, and a literal `FAIL` in reply to `status` is not one. It does not see an answer that another program gets: `opendot-wifi-recover diag`, a manual `wpa_cli` or Improv. While something else holds `recover.lock`, such as an Improv trial, checks are skipped. If the next check that gets the lock starts within 120 s of the start of the last one, the silence goes on, even if `wpa_supplicant` answered the holder of the lock in that time; after a longer gap it starts again. The restart can then discard a network change made after such an answer.
- Attempts are 900 s apart, so in practice this restart comes after about 4200 s when the silence began with the episode, and at most about 4800 s after the last answer. Both numbers assume that every check may act (no hold, both daemons running, the watchdog marker present, `recover.lock` free) and that the state can be saved. A check that may not act and a failed save each add their time.
- The spent exception, the counters and the time of the next attempt are saved before the old process is stopped. A supervisor that is killed in between has spent the attempt and does not repeat it. If that cannot be saved, the old process keeps running, nothing is spent and the next check tries again.
- The state file is read once, when a supervisor takes over (see **One supervisor**). From then on its memory counts, whatever happens to the file. One failed save therefore does not repeat a scan, a link cycle or a DHCP signal, and does not carry a spent exception into the next episode, and a file that is replaced, emptied or removed meanwhile is written again at the next save.
- The limits of the episode and of the boot hold across supervisors only as long as the saved state stays readable during that boot. A supervisor that takes over and finds the file missing, empty or unreadable starts with full budgets, and one that finds a count missing starts that count at zero. A supervisor that takes over after failed saves uses the last saved state and can repeat what came after it, for example a link cycle, but no restart, because a restart needs a successful save first.
- A state file without the record of the exception, left by an earlier version of the script, counts the exception as spent if it records a restart in the episode.

So neither a difference that the comparison sees nor a file that it does not understand leads to a restart while memory can be read. If `wpa_supplicant` stops answering after that, the exception can undo it 3900 s later.

*A pending Improv restoration* is a deliberate exception to "no restart without a match". While `improv-restore` is there after an interrupted Improv trial and both `reconfigure` and `status` fail, class `no-answer` skips the comparison and keeps the 600 s threshold, up to 3 restarts per episode, since the file is what must be restored. `list_networks` is not asked, so this also happens if it would answer and show a difference. The file then needs no `network` block, because an interrupted first setup has none, but it must exist and not be empty.

*Outages that no restart ends.* `wpa_supplicant` stays as it is, and only the watchdog's restart, a power cycle or an answer from `wpa_supplicant` can help, when:
- `wpa_supplicant` answers and the runtime file is not fully understood;
- no Improv restoration is pending, and the runtime file is missing, is not a readable regular file of at most 65536 bytes, or has no `network` block;
- the list and the file differ for good: a change at run time that nobody takes back, a malformed list, or one that may be cut;
- `wpa_supplicant` is silent again after the exception was used in the same episode;
- the restart budgets of the episode or of the boot are used up;
- `wpa_supplicant` ignores the termination signal; each attempt is then spent without a restart;
- the state file can never be written; one failed write only delays the restart to the next check. Scan requests, reassociations and link cycles go on in both cases;
- the supervisor can write nothing in `/run/wifi`. Then no command can be run and no check acts at all.

The watchdog's restart does not come if the network flag was never true in this boot or is still true. The exception does not depend on the comparison, so a file that `wpa_supplicant` cannot load leads to three failed starts, described below.

Otherwise the old process is stopped by its PID file (checked against `/proc/<pid>/comm`), awaited for up to 10 s, and a new one is started from the unchanged runtime file with `S41wifi`'s command line. Up to 3 attempts are made, each bounded to 5 s plus 1 s for its PID file, so `wpa_supplicant` is missing for at most about 20 s (the bounded polls add up to a second per attempt). That is inside the watchdog's 60 s tolerance with its 5 s checks. `udhcpc` is never stopped.

**Remaining risk of a restart.** If all three starts fail, `wpa_supplicant` is missing; PR #22's watchdog stops feeding 60 s later and the hardware watchdog resets the unit. The supervisor logs this to the kernel log (and so to pstore), spends the boot's restart budget so it never tries again in that boot, and does not try to start `wpa_supplicant` itself any further, because that would weaken the watchdog's check. Such a reset counts as a failed boot for Design A (`FAIL_COUNT` + 1, cleared after 600 s of checks with the network flag true in a later boot, or reset to 0 by a clean end). It needs a stuck Wi-Fi episode of at least 600 s and a `wpa_supplicant` that then cannot start, a state in which the unit is unreachable anyway. If it repeats on every boot, Design A falls back to the other slot, which is the intended outcome for a slot whose `wpa_supplicant` cannot start.

**One supervisor.** The running supervisor holds an exclusive flock on the directory `/run/wifi` itself until it ends. It is a kernel lock, so it also ends with a `SIGKILL` and nothing has to be cleaned up. The commands that the supervisor starts do not inherit it, but the shells around them do. A supervisor that is killed while a command hangs can therefore leave this lock and `recover.lock` held until that command reaches its time limit of about 10 s: after a kill during a hanging `wpa_cli status` in the lab both were held for 9.28 s. The `sleep` of a poll keeps them for at most a second. A second supervisor tries the lock every 15 s and does nothing else meanwhile: no check, no save and no heartbeat. When it gets the lock, it reads the saved state and continues from it. `S42wifirecover restart` works the same way, so the new supervisor may wait up to about 70 s for a link cycle of the old one. Two cases remain: a supervisor that is stopped or hangs without ending keeps the lock, and nothing takes over (the image starts one supervisor and nothing replaces it today either), and a `/run/wifi` that is removed and created again by hand gets a lock of its own.

**DHCP.** When `wlan0` becomes associated again after a disassociated check and no hold exists, the supervisor sends `SIGUSR1` (renew) to `udhcpc` once. The intended outcome is that a lease from before the outage is confirmed or replaced and that a default route removed by a link cycle comes back, but neither is guaranteed. Under a hold this renewal is skipped, as described under **Hold** below. A lease counts as usable when `wlan0` has an IPv4 address and a default route and the gateway answers ARP. Without BusyBox `arping` the gateway is not probed, so an address and a default route are enough and a dead gateway goes unnoticed. While `wlan0` stays associated without a usable lease, the supervisor sends `SIGUSR1` after 60 s, again after 180 s, which covers a lost ACK, and then every 30 min. It sends the signal and cannot confirm that `udhcpc` acted on it.

**No release.** The supervisor does not send `SIGUSR2`. A release followed at once by `SIGUSR1` could be handled in the wrong order, which left `udhcpc` released, sending nothing, until the next signal 30 min later. Without an address `udhcpc` already keeps searching, and with one `SIGUSR1` falls back to a new search by itself when the renewal gets no answer. If a DHCP server keeps confirming a lease that is unusable, for example one with a dead gateway, `SIGUSR1` gets the same lease back; the release was one attempt to get another.

**DHCP signal failures.** A DHCP signal that fails counts as not sent. When a check reaches a DHCP signal through `act` and `udhcpc` is not running or `kill` fails, the log line names the failure instead of `done` and the 60 s, 180 s and 30 min progress stays as it was. The same signal is then tried again at every eligible check while it is still due. A check is eligible when the supervisor may act, so a hold makes it ineligible. A signal stops being due when the lease looks usable again, when a check with the hold present reaches the lease logic, or when `wlan0` loses association. Each of these resets the ordinary retries. The renewal after reassociation is different. A lease that looks usable again does not stop it. When its signal fails, it is tried again at every eligible check until it succeeds, until a check with the hold present reaches the lease logic or until `wlan0` loses association. The Improv renewal does not go through `act`. When its signal fails it logs nothing and keeps its marker, so the next associated check without a hold tries again. The supervisor does not promise a DHCP log line from a check that ends before it reaches the DHCP signal, for example while a daemon is missing.

**DHCP signal limits.** A successful `kill` shows that the signal was sent and not that `udhcpc` received or handled it.

**Limits.** The supervisor never reboots, reloads or unbinds the driver, writes `/etc/wpa_supplicant/wpa_supplicant.conf` or the runtime copy, starts a second `udhcpc`, restarts a daemon that died on its own or touches `/run/opendot/reachable`. It never uses `add_network`, `remove_network`, `enable_network`, `disable_network` or `save_config`. It uses `set_network` only for the in-memory `scan_ssid` flag described [below](#names-after-the-connection).

**Watchdog and trials.** Unchanged. The watchdog's checks stay true during every action except a `wpa_supplicant` restart (at most about 20 s, above). A trial boot still needs the remote confirmation; recovery can only make that confirmation possible, never create it.

### Provisioning and recovery

Each recovery step takes an exclusive nonblocking flock on `/run/wifi/recover.lock`. The [Improv lease guard](improv-ble.md#dhcp-evidence) takes the same lock. A busy step skips all checks and actions, preserves its budgets and still permits the supervisor heartbeat. The child runner closes descriptor 9 so a daemon cannot retain the lock. The lock file stays in place. The lock that keeps a second supervisor out is another one, on the directory (**One supervisor** above). The kernel releases ownership when the last descriptor closes. The link restoration record separately excludes a trial while a link cycle is unfinished. `S41wifi` takes it for its search by name after DHCP. The lock does not serialize the rest of `S41wifi` or manual changes.

Before adding a temporary profile, Improv creates an empty `improv-restore` file under the lock in `/run/wifi`. A new trial refuses to start while restoration is pending. After an interrupted trial the supervisor waits for the lock, both daemons and the watchdog check. A hold defers restoration. It asks the supplicant to reload its runtime file using `reconfigure`. A failed request leaves the marker for another step. If status also stops responding, the usual 600-second threshold and restart budgets apply, without the comparison of memory and file and also for a file without a `network` block, as an interrupted first setup leaves it. A reload discards any unrelated in-memory profile edits too, so provisioning requires exclusive control of the profiles.

If a writer exits with `improv-publish` present, the supervisor runs `opendot-agent recover-wifi` under the same lock with a timeout. The command re-reads the stored profile and replaces both RAM copies. If the first save stopped before any profile was published, both original files stay in place. If the command fails, the supervisor leaves the marker for retry. Success changes it back to `improv-restore` before reloading. Conflicting markers prevent both actions. A pending publication excludes new trials.

An acknowledged reload or a normal rollback after selecting a network renames the marker to `improv-renew`. On association the supervisor requests DHCP renewal even if the previous address still looks usable. It removes the marker after successfully signalling the DHCP client. Normal lease health checks still apply. The markers only survive a process restart within the same boot.

### Names after the connection

After its connectivity work, a check uses the [startup record](buildroot.md) in `/run/wifi/names` to set `scan_ssid` in the memory of `wpa_supplicant`. It never writes the runtime file or changes a block with its own `scan_ssid`.

**When startup already searched by name**, the runtime file contains the settings that `S41wifi` added. The record identifies those blocks.

- **Joined:** at the first check, and whenever the joined network changes, the other recorded blocks are set to 0. On a network of `fallback.conf` the blocks of the configuration are set to 1, so they are also turned on again after a move from one of them to a network of `fallback.conf`. This happens only while `list_networks` matches the runtime file and its ids are the positions of the blocks. A cut or unreadable list, a difference or an unknown current id leaves the names on.
- **Lost:** after `NAMES_AFTER` (120 s) of confirmed loss the recorded blocks are set to 1. An id is used only while `list_networks` shows it with the network name of its block, spelled the way `wpa_supplicant` prints it. An id that is missing, shows another name or has an incomplete row is skipped, so a network added by hand under a reused id is left as it is. Nothing else in the list has to match the file. Only the time between two checks that both got an answer without a joined network counts, at most 60 s apart. A check without an answer, under a hold or beside Improv counts nothing and resets nothing; a joined network resets the count. No search is requested.
- **Reload:** after a restart of `wpa_supplicant`, a `reconfigure` of the supervisor or `improv-renew`, which a failed Improv trial leaves after it may have reloaded the file itself, the names count as not yet narrowed. While `improv-renew` stands they count so at every check: an unfinished pass goes on and a new one follows. A restart numbers the networks from 0 again, so they are narrowed at the next joined check. A `reconfigure` does not: `wpa_supplicant` 2.11 goes on numbering, the ids are no longer the positions of the blocks, and every name of the file stays on until `wpa_supplicant` is restarted or the Echo reboots.

**When startup joined without adding any names**, the record identifies eligible blocks and the positions joined at startup. It includes the uptime in hundredths of a second when `S41wifi` began connecting. A missing or malformed start time invalidates the record. A new start cancels outstanding changes and resets activation, the loss clock and its previous sample, even if it happens between checks and writes an identical configuration. Restarting only `wpa_supplicant` preserves the loss clock.

The service remembers the positions of networks it has seen joined with the search off, including the first connection and all copies of the same name in either file. It stores no names in the state file and logs none. A failed list does not discard an observation. An unreadable id or search flag also excludes the observed name as a precaution. These exclusions survive service and supplicant restarts and a new quick start with the same runtime file checksum, same number of primary profiles and valid position mapping. A different checksum or primary count starts a new set of exclusions. A start that already searched by name uses the separate rules above. Rebooting clears the records in RAM.

- After 120 s of confirmed loss the other recorded names are enabled. The service does not request an extra scan. On the next connection it turns the other names off, except that on a fallback network the eligible names of the main configuration stay on. A newly visible copy turns off an automatic search for the same name elsewhere.
- After a restart or `RECONFIGURE` the added searches are off because the runtime file has no added flags. During a continuing long loss the service turns them back on. The list must be complete, the ids consecutive from a nonnegative offset and the order, escaped names and disabled settings consistent with the file. The current row must agree with the connected id and name. An incomplete list, unknown file syntax, inconsistent current row or duplicate name with different search settings defers changes until a matching check. A new offset starts a new pass. If the supplicant joins a hidden network from its cache after `RECONFIGURE` while the flag is off, the service can mistake it for a visible one.
- With only one saved network and a visible start, the service makes no extra control requests. For multiple networks a check can read `list_networks` and, on a change, the current `scan_ssid`. If these two reads take at least 5 s together, setting the names waits for the next check.

**A manual hold after a quick start.** While `recover-hold` exists the names step makes no control requests. It uses the status already read. A `COMPLETED` answer resets the loss clock and breaks the chain of loss samples. A single nonempty `ssid=` line excludes every exact match in the runtime file, using the same escaping as the supplicant. If the line is missing, empty, repeated or unknown, the service keeps the previous exclusions and infers nothing from the id. A name already enabled can still be sent by the supplicant during the hold.

If the service sees a connection during the hold while temporary searches are active, it cancels the previous pass. After release it starts turning off all temporary searches at the first check with a verified mapping. This includes the observed network whether it stayed connected or disappeared. The service requests no disconnect, reassociation or scan for this change. A mismatch defers writes. New searches wait until the old ones are off, even if the mismatch lasts longer than 120 s. A fallback connection cannot start another search before a fresh 120 s of confirmed loss.

While turning these searches off, the service uses the same rule for names in the status as during the hold. It skips `get_network` and can try at least one remaining id even when the list alone takes 5 s or more. A change of connection or a second hold preserves progress. A new supplicant or a verified change in the id offset starts the pass over.

A hidden network seen during the hold or while the service is turning off searches can be mistaken for a visible one. This can also happen if the supplicant joins it from cache after the search is off. To find it by name from the first scan, set `scan_ssid=1` in its stored block.

The requests of one change make a pass, in which every id gets its turn. After `FAIL` the step goes on with the next id. A request without an answer ends the step, and the next check goes on with the ids not yet tried. A pass with a refused, unanswered or skipped id starts over at the next check, and only a pass without one counts as done; an id that is refused for good is so asked once per check for as long as the joined network or the loss lasts. Once the reads above are complete a pass sends at least one `set_network` per check if one is left, and no further one after 5 s. The names step alone can hold `recover.lock` for about 20 s with two slow requests. The whole recovery check can take longer. An Improv trial started meanwhile fails once. While a change is unfinished it is saved as not done. A record whose checksum does not match the runtime file is not used. Changes require the watchdog marker and no hold.

### Operational controls

**Hold.** `touch /run/wifi/recover-hold` defers Improv recovery and turns routine actions into a logged `hold: would …`. The hold does not spend the restart budget or the link cycle budget. A cycle is counted and saved only after the supervisor has found no hold, so an interruption at that decision leaves the count as it was. While `wlan0` is disassociated, the age of the episode and the spacing timers keep running under a hold. A held decision is therefore logged once per interval and not at every check, and the action is tried again only at the next interval. The supervisor still undoes a link down that it made itself but does not reassociate while the hold exists. The hold file is on tmpfs, so a reboot clears it.

While `wlan0` is associated, only a check that reaches the lease logic with the hold present clears the lease timers, and that check also skips the address and gateway probes. A pending Improv renewal takes precedence. It stays in place under the hold, and the first check after the hold ends sends it even if the lease looks usable. A pending Improv restoration stops the step before the lease logic, so the lease timers stay as they were until the reload succeeds and the renewal that follows restarts them. The ordinary renewal that follows a reassociation is skipped under the hold and logged once as `hold: would renew the lease after reassociation`. It is not made up when the hold ends, so a lease that looks usable then gets no signal. Without `arping` that judgement rests on the address and the default route alone, so a lease with a dead gateway can stay unrenewed after a hold. A lease that does not look usable follows the normal 60 s and 180 s delays, counted from the first check after the hold ends.

The supervisor tests the hold file shortly before each action. A hold that appears only at that last test keeps the lease timers and does not advance the renewal progress, so the action is tried again at the next check. A hold created after that test lets that one action run. A hold that is created and removed between two checks is never seen and leaves no trace. The supervisor sends the signals and cannot confirm that `udhcpc` acted on them.

**Logs.** Class changes (with `wpa_state` and the scan count) and actions go to the kernel log (`wifi-recover: …`) and `/run/wifi/recover.log`, with the uptime. They carry no SSID, BSSID, MAC or IP address. `opendot-wifi-recover diag` prints a redacted, read-only snapshot. It covers:
- the watchdog marker, the class state and the daemons;
- `operstate`, `carrier` and `carrier_changes`;
- an unfinished link cycle;
- `wpa_state`, the network ids and flags, and whether memory matches the file;
- the scan count, and whether a configured network is visible;
- IPv4, route and gateway as yes or no;
- the last lines of the logs, and filtered kernel lines.

`opendot-wifi-recover redact` filters any log the same way.

## What the network check sees

The watchdog's network flag is local. It holds in a check when the local liveness checks pass (`wlan0` exists, `wpa_supplicant` and `udhcpc` run and port 22 listens) and `wlan0` has the up and running flags, an IPv4 address and a default route in `/proc/net/route`. The daemon sends no packet, so the flag does not show that a gateway, the router, Home Assistant or the internet can be reached. One check with the flag true is enough to arm the restart rule for the rest of the boot. A probe on a real kernel in a private network namespace used a veth pair named `wlan0` whose peer did nothing. With an address and a default route the flag stayed true although a connection to the silent gateway timed out. It turned false when the carrier dropped, when the address was missing and after an administrative link cycle removed the default route. A link-local address with a default route and no gateway also counted as up. The same intent appears in [Design A](mainline-uboot.md#55-u-boot-boot-decision), where an unreachable address and a router outage look alike from the board.

### Synthetic outage boots

A host simulation ran the repository's supervisor C source against a simulated board with fake `/proc` and interface calls and a simulated clock that advances 5 s per check. It ran from a private copy of the tree and is not part of the repository. Each boot saw no address until a sample at 10 s or 30 s. That one sample had the link, an address and a default route, and it armed the restart rule. Afterwards the board lost the address, the carrier or the default route for the rest of the boot. Each of the three losses ran with both sample times over six consecutive boots, which makes 36 boots. Every boot logged `network up` once and `network lost` once, kept feeding, then made one `sync` and one restart request, 3600 s after the first check that saw the loss, at 3615 s or 3635 s of uptime. The model accepts the request, ends the boot there and starts the next one. Each boot therefore shows one request by construction, which does not show that a real outage makes exactly one.

A control with no network for 10 simulated hours never logged `network up`, never started the lost timer and made no `sync` or restart request. A boot that never saw the network therefore makes no request by this path, however long the loss lasts, and keeps feeding on local liveness. A second control that held the network from the 30 s sample for 10 hours also made no request.

The fail counts come from the repository's host build of the U-Boot selection code, driven by a model of clean and abnormal ends. The model treated each completed restart request as a clean end, which resets the count to 0 whatever it was before, including a count of 2 left by two earlier abnormal ends, and started the next boot on the same slot. Had a boot that followed two earlier abnormal ends also ended abnormally, the model selected slot B on a count of three. No U-Boot, reboot-mode register, hardware watchdog or board took part, so these counts are model output and not a record of what a real next boot stores.

No recovery service ran. `opendot-wifi-recover` was absent, so no link cycle, DHCP renewal or restart touched the injected state, and how its actions interact with the 3600 s timer is untested here. The model ends the boot at the accepted request, so the restart itself is outside this simulation. [Shutdown before the restart syscall](watchdog-restart.md#shutdown-before-the-restart-syscall) covers a restart through init and says that the daemon's own request path differs. The private [experimental shutdown marker](watchdog-restart.md#experimental-shutdown-marker) labs are separate, simulated and not in the image, and had no part in these boots.

### Fallback slot restart loop

A second host simulation tested what a fallback boot does when it ends in the restart request. It is historical evidence from a private run at `e3e01d8`. The supervisor C source and the U-Boot C selection code ran unchanged, with one added test file under `bootctl/tests` that is not part of the repository. The patch has the SHA-256 `5064ac2685f2e610ec3b6cd0d24d4d1c445783902fa7edb8e48b3e21b2d61312` and all 11 tests of that file passed. The real host build of the supervisor ran against a simulated board. The Rust model of the selection made every boot decision, and the U-Boot C code served as an oracle that had to agree with it. The test model supplied the crashes and the effect of a clean restart on the fail count.

With a fail limit of 3, the committed slot X crashed before the network on three boots (fail counts 0, 1 and 2), and the fourth boot ran fallback slot Y with count 3. Y saw one sample at 10 s with the link, an address and a default route and lost the carrier at 15 s. The count was not cleared. The supervisor made its restart request at 3615 s. The model treated the request as a clean end, which resets the count to 0, so the next boot was X again as a normal boot with count 0 and the cycle began again. One run is three cycles of four boots, which makes 12 boots, and the fallback boots are boots 4, 8 and 12. It ran once with X as slot A and once with X as slot B, so each direction has 12 boots, and the boot record never changed. A variant that kept the network up for 610 s before the loss cleared the count at 610 s, made its request at 4220 s and ended the same way, again with 12 boots in each direction.

Two controls stayed on Y. With no network sample at all, Y ran for 2 simulated hours, kept feeding and made no request. When the simulated kernel refused the request at 3615 s, the board stayed on Y with count 3 and the supervisor asked again no earlier than 7215 s.

The supervisor wrote identical logs and events for seven boot reasons. The test gave the real supervisor build hand-made boot information for slot B with count 3 and no trial, and ran one scenario for each reason, a network kept up for 610 s and then lost. The reasons were normal, fallback, both-failing, fallback-load-failed, no-record, trial-failed and manual. The other three reasons of the model (trial, key and trial-load-failed) were not tried. The result shows only that this supervisor build ignored the reason in that scenario.

A separate sweep of 39424 selector cases ran in the Rust model of the U-Boot selection, and every case was checked against the U-Boot C code. The cases combined both committed slots, fail limits 1 to 7, fallback allowed or not, the other slot marked bootable or not, 11 reboot-state register values, counts 0 to 15 and the four combinations of loadable and unloadable slots. Every case used two identical valid record copies and no key, and U-Boot stopped in 14784 of them. The sweep asserted that a boot with the reason fallback ran the slot other than the committed one, and that a boot with the reason normal, fallback-load-failed, no-record, trial-failed or manual ran the committed slot. It then grouped the boots that were not trials by running slot, reason and count. Only both-failing had groups that fit both committed slots, and there were 28 of them. The sweep says nothing about damaged or missing records, trials or the key.

No U-Boot, kernel, hardware watchdog, board or recovery service took part, so the count a real next boot stores and the effect of a real restart request are not shown. The 12-boot runs above are separate from the 36 boots of the [synthetic outage boots](#synthetic-outage-boots) and are not added to them. The run changed no production source. The loop is modelled behaviour and remains an unresolved risk in [release readiness](release-readiness.md#1-remote-trial-confirmation-no-loops-on-router-loss).

**Characterization tests in the repository.** Four ignored tests in [`bootctl/tests/supervisor.rs`](../bootctl/tests/supervisor.rs) repeat the main path and the two controls on top of `65c4206`. They are separate from the historical run and carry neither its patch hash nor its counts. Each boot decision comes from `Device::boot(Key::None)` of the shared test code. The Rust model decides and the U-Boot C selection code, built for the host, has to agree. The supervisor C source runs on the simulated board for the fallback boot. No second model of the selection was written. The tests crash the committed slot X three times without running the supervisor and expect fallback Y with count 3 as boots 4, 8 and 12 over three cycles in both directions. After the supervisor's restart request they apply an orderly restart to the model.

The tests run selected simulated checkpoints and do not sample the network continuously. In the main path Y has a sample at 10 s with the network and a loss at 15 s. A check at 3614.99 s finds no request and the request comes at 3615 s with the clear file still empty. In the variant the network stays up through checkpoints at 610 s and 615 s and is lost at 620 s. The clear file is empty at 10 s and holds `1` and a newline from the 610 s checkpoint on. The test passes that observed clear to the model with `Device::clear_fail_count` before the orderly restart, because the simulated board file does not reach the model's register by itself. The request comes at 4220 s and the committed slot is selected again with count 0. With no network sample, checks at 3610 s and 7200 s find the supervisor alive and feeding and no request. When the first request at 3615 s is refused, no second request exists at 7214.99 s, the retry comes at 7215 s and the board stays on Y.

The crashes, the transfer of the clear and the effect of a clean restart on the count come from the tests. The real C code runs on the host, but no real bootloader, kernel, hardware watchdog or board executes.

The ordinary suite and CI skip these tests, and nothing requires the loop to stay. The command is `cargo test --locked -p opendot-bootctl --test supervisor -- --ignored a_fallback_boot`. All four passed on top of `65c4206` with this change. When the loop is fixed, replace them with a regression test that asserts the safe behaviour and delete them.

## Compared with WallView

WallView's health supervisor (`docs/wallview-os.md`, "Unattended recovery") solved the same problem on an RTL8723DS. It has the classes `ok`, `fast`, `ap-missing` and `slow`. It restarts the network after 3 min and then every 30 min, and does an SDIO unbind and bind after 8 min for the fast class. It does nothing for `ap-missing`. Every probe has a time limit (its `iw` can hang with the driver). It holds while the panel lock is held, and reboots only from the supervisor, with long, growing delays.

OpenDot takes the classes, the `ap-missing` rule, the time limits with abandoned probes, the hold and the bounded repetition. It leaves out the SDIO reset and the reboots: there is no evidence yet that the `mt7663s` needs a reset, and the reboot policy belongs to the watchdog and Design A (#15, #22). If the bench shows that only a driver reset helps, that is a separate PR with its own review.

## Verification

Run the full recovery suite on Linux with `sh tools/test-wifi-recover.sh`. To run just one part, use `SHELL_UNDER_TEST=dash sh tools/test-wifi-recover.sh --part 2`. The final line names the selected part. The runner needs Python 3 and GNU `timeout`. Each part runs in its own process group so that Ctrl-C stops the part and its children.

Put a new case next to related cases inside one `if part N; then` block, before its closing `fi`. Give a new block a unique positive number. Keep the header at the left margin and never nest blocks. Each block must pass `sh -n` on its own. Run `python3 -IB tools/test-wifi-recover-parts.py` to check the runner itself.

Offline, in CI and locally, `tools/test-wifi-recover.sh` runs under `dash`, BusyBox `ash` and `bash`, with `shellcheck`. Its stubs:
- `ip link set wlan0 down` removes the default route as the kernel does, clears the up flag in a fake sysfs and sets `INTERFACE_DISABLED`; `up` reverts the last two;
- each `ip link` call can fail, hang, be killed, or take effect late, with or without its effect;
- `udhcpc` restores it only on an ACK;
- `wpa_cli` and `ip` can hang for real.

The cases:
- a healthy link;
- the bench case: a stuck scan from the start of the outage;
- a stuck scan whose access point returns at 900 s;
- empty air;
- a 2 h access-point outage;
- a visible network that does not associate;
- the c1 simulation (an in-memory change; no restart), also followed by a `wpa_supplicant` that stops answering;
- `[DISABLED]` flags swapped between two networks, and matching with the `disabled` line before or after `ssid`;
- two networks with one SSID, in the order of the file and swapped;
- a file-swap simulation (restarts allowed, the outage survives them);
- a disabled or disconnected network, and an interface taken down;
- three failed starts, and a `wpa_supplicant` that does not stop;
- the watchdog from `main`;
- a link cycle that drops the route followed by a lost ACK;
- a stale lease;
- `S41wifi` still connecting, the hold, a missing daemon, a `wpa_supplicant` that does not answer (put off, then one restart), and one that answers `list_networks` again but not `status`;
- a silence that begins late in a long outage, one interrupted by a readable list or by a gap without checks, one interrupted by a new start of the supervisor, a second one after the exception was used, and a restart that cannot be recorded. The cases with a silence run one supervisor process through all its checks; most others start a new process for each, from a copy of the script whose only command is one check. The installed script has no such command;
- `recover.lock` held during a silence by something else, for the 45 s of one Improv attempt and for its five-minute window: `wpa_supplicant` is asked nothing meanwhile and gets one restart afterwards;
- one supervisor, two, and one that is started again in the middle of an outage, each with saves that never fail, fail once, for a while or for good, and each with a runtime file that matches the list, is damaged, differs, or both. In every combination there is at most one restart without the comparison per episode and only during a silence, at most six restarts per boot, and none after a difference was found. Two supervisors do exactly what one does;
- two supervisors while saves fail, also with a state file that is lost, emptied, replaced or unreadable meanwhile: one of them acts, and after its `SIGKILL` the other one takes over at its next check, also while a command of the first one still hangs. The counters and the spent exception go with the saved state;
- injected write errors: a silence that ends while the state cannot be written, or while the supervisor's files can be neither changed nor removed, and a state with one line missing; and a state file from before the exception was recorded;
- really hanging `wpa_cli` and `ip`, in real time;
- the per-boot cap;
- an `up` that fails once, twice, five times and always, hangs, or stays stuck in the kernel (simulated with a stopped parent process);
- a `down` that is refused, killed, times out with and without its effect, or lands late;
- an interface that was down before the cycle, is taken down after our `up`, raised by someone else, or replaced;
- `TERM` and `SIGKILL` inside the 2 s window, a second instance, stale and broken records;
- `S41wifi` starting, `wpa_supplicant` stopping, a hold and disabled networks inside the window;
- interrupted Improv trials with a busy lock, hold, absent watchdog marker, failed reload, unresponsive supplicant (also in a first setup without networks, and with a missing runtime file) and delayed association;
- one failed save at each of several points: before a restart with and without the comparison, at the end of an episode, after a restart that failed, around a link cycle, and at every save of a round with a scan, a reassociation, a link cycle, a restart and DHCP signals. The actions stay the same as without the failure, except that the restart comes one check later;
- 128 runtime files, 91 that `wpa_supplicant` loads and 37 that it refuses, each through the comparison: 27 of the loaded ones can match, the others are not understood; and a network added at run time to each;
- a file in the style of Fire OS, with invented names, that gets its restarts, and seven files that get none in more than 4200 s of outage while scan requests, reassociations and link cycles go on: the same file with `bssid`, a comment after a brace, two names in one block, a comment beside `priority=08`, a NUL after a name, a second name behind an over-long comment with a NUL, and an unlisted field beside a network that was disabled at run time;
- a last line `# end`, and each value of `scan_ssid` in the file, which `list_networks` does not show and the comparison leaves out: restarts go on;
- a `list_networks` that replies `FAIL`;
- a reader that fails after the first of two networks, and one that ends with status 1 or by a signal behind a copy of the list in the file itself, a comparison that fails with status 2 while `status` is silent and the list answers, a pipe and a directory in place of the runtime file, and a file of 65536 and one of 65537 bytes;
- a silent `status` with a list that answers, while the file is too large, cannot be read by `grep`, or is missing with an Improv restoration pending: when the file is whole again and the list fails, the restart without the comparison does not come;
- damaged files with a matching and with a different list, such as an open `cred` block before a network, a wrong line after a good name, and a NUL byte;
- hexadecimal SSIDs, an unclosed `network` block and a redacted `diag`.

Every case also checks:
- nothing reboots or reloads the driver;
- no `udhcpc` is started;
- the runtime configuration is byte-identical;
- only an interrupted Improv trial permits a configuration reload and the number of requests is checked;
- no SSID or address reaches the logs;
- no temporary file is left behind.

The bench trial from RAM on the existing boot is a separate, reviewed procedure outside the repository, pinned to this PR's head. It uses a file-swap simulation, so a restart cannot end the outage early. It checks a full 900 s without the network, then after the return:
- an unchanged `boot_id`;
- association;
- a fresh lease;
- SSH.

Installing the image on `echo1` needs its own review as a change that can cut the only remote path.
