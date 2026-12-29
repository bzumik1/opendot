# `bootctl`: the Linux side of the slot record (offline)

`bootctl/` is a Rust library (`opendot-bootctl`) that decides and serializes every change Linux makes to the Design A slot record in `cache` (`docs/mainline-uboot.md` sections 5.3 to 5.7). It is the step "Linux cannot commit a record" of section 3.16.

**Scope of this crate.** The library provides decision logic, a record codec and host stores in memory or regular files. The separate [UBI backend](../bootctl-ubi/) runs in a [synthetic NAND lab](ubi-current-results.md). The image service does not link a slot writer. The results below come from host tests and a QEMU guest. See [Simulation is not a power-cut test](#simulation-is-not-a-power-cut-test).

## Modules

| Module | What it does |
|---|---|
| `record` | The 64-byte record of section 5.3, padded with `0xFF` to the 4096-byte LEB. `parse` applies U-Boot's checks in U-Boot's order; `encode` refuses any record U-Boot would reject, and also unknown flag bits |
| `seq` | `is_newer` (`(int32)(a − b) > 0`), `next` (1 after `0xFFFFFFFE`, never 0 or `0xFFFFFFFF`), `select` (U-Boot's choice of copy: newest valid, LEB 0 on a tie) |
| `snapshot` | Both copies as read: valid (record and raw LEB), invalid (why) or unreadable. A read error counts as invalid for U-Boot's choice, as `od_read_record()` does; it blocks every Linux write except `repair` outside an update trial, which the control daemon uses only as described under *A copy that cannot be read, or reads with a bad CRC* |
| `chosen` | `/chosen` from OpenDot U-Boot (section 5.6) parsed from property bytes: slot, boot reason, trial, fail count, record `seq`. Absent `opendot,slot` means the stock loader; malformed or inconsistent properties are errors, never defaults |
| `uboot` | A Rust model of `od_decide()` and `od_load_failed()`, used by the simulator. It is checked against the real C on every run of the tests, and again at every simulated restart (below) |
| `txn` | The record transactions, with their preconditions |
| `device` | Linux `DeviceLink` checks the current boot, probes the encrypted agent service and uses the supervisor socket |
| `identity` | Which system runs: `/chosen`, the kernel's `boot_id` and what stage 1 verified, joined into a `RunningSystem` (see [Identity of the running system](#identity-of-the-running-system)) |
| `confirm` | The device side of a signed remote confirmation, and its wire format (see [Remote confirmation](#remote-confirmation)) |
| `control` | The remote side: orders, the answer to a device's statement, and the ledger of attempts (see [The controller](#the-controller-and-failed-builds)) |
| `store`, `mem` | The `RecordStore` trait (`read(lnum)`, `change(lnum, 4096 bytes)`), whose `change` stands for one atomic LEB change, and `MemStore`, an in-memory store with fault injection |
| `file` | `FileStore`, the same trait over a directory of regular files with the geometry of `cache` (see [The file backend](#the-file-backend)) |

## Transactions

Every write goes through one routine: the new record is written to the older or invalid copy first (LEB 1 when both are equal), read back and compared byte for byte, then the other copy the same way, and finally both copies are read again and must be identical and equal to what was written. Any error stops at once; the result is reported as uncertain, and the caller reads the record again and repairs before anything else. The untouched copy still holds the previous record, so the newest valid record is always the old or the new one.

All writing transactions except the two repair paths refuse (`Refusal`, nothing written) when a copy cannot be read, when no copy is valid, or when the two copies differ. `begin_update`, `begin_verified_update`, the lease's `recheck`, `mark_installed`, `authorize_trial`, `commit_trial` and `adopt_running` also refuse a record with unknown flag bits (`Refusal::Record(UnknownFlags)`, nothing written). `recreate` refuses it as a valid record that is present.

Neither repair path writes over a valid copy with unknown flag bits, whichever copy is newer: another system wrote it, and its bits would be lost. The copies then stay different and every other write stays refused until a system that knows the bits repairs them; U-Boot still boots the newest valid copy. During an update trial a repair also refuses to copy a chosen record with unknown bits. Outside update trials `repair` copies such a record over a copy without unknown bits, all bytes unchanged. Two matching copies need no repair, so both paths report them as consistent, and `settle_trial` accepts them: it writes no record, and a refusal would only let the time limit reset a committed trial. This also holds for a control daemon that starts again after the commit, because it runs `repair_trial` before `settle_trial`. The daemon reads both copies again after a repair. If one cannot be read then, it repeats the repair instead of taking a committed trial for an open one.

**A copy that cannot be read, or reads with a bad CRC.** `repair` itself writes over such a copy at once, and it cannot know what the copy held. The control daemon retries a refused repair, so a single bad read in a retry was enough to write over a copy with unknown flags that an earlier pass had refused to touch. Outside update trials the daemon therefore repairs through `AutoRepair`, which decides from the same reading that it then writes from. It treats a copy that cannot be read and one that is not a valid record alike, as *lost*:
- When both copies are valid, it does what `repair` does.
- The daemon remembers the last valid content it has read from each copy, also when the other copy was lost at that moment and whatever the read was for: a repair, a statement, an approval, a trial or a loader update. The store itself notes every read of a record (`UbiStore::read` into `Seen`), and `World::open`, the only way the daemon gets a store, takes that memory as an argument, so a new kind of request cannot leave it out. If a lost copy is one it remembers, that content decides: a copy that `repair` would not write over, because it has unknown flags or is the newer one, is left alone by this daemon for good.
- Otherwise a lost copy is written only after three passes in which that same copy was lost and the other one was valid, each at least 5 s after the one before. A pass in which the copy was valid, or in which only the other one was lost, starts the count again. A pass in which both copies were lost says nothing about the copy, so it does not count and does not start the count again either.
- With the daemon's retries after 5, 10, 20, 40 and then every 60 s, a copy that is really damaged is repaired about 15 s after the daemon starts. Every pass in which the good copy fails too moves that to the next retry: with one such pass among the first three the repair comes after about 35 s, and a good copy that can hardly be read delays it for as long as it takes to read it in three passes. Until then every update is refused.
- With a boot sequence of 0 a copy that cannot be read is never written.

Why a bad CRC counts as lost: from one reading, a copy torn by an interrupted write cannot be told apart from a good copy with a passing read error. Only the second one reads well again, so the daemon waits for that. An interrupted write is still repaired, 15 s later than before, or later still while the good copy fails now and then.

Why the daemon does not leave a lost copy alone altogether: U-Boot would still boot the other copy and fall back, but `begin_update`, `begin_verified_update`, `mark_installed`, `authorize_trial` and `commit_trial` all refuse while a copy is lost. A device with one damaged copy could then take no update again, and there is no command that repairs the record on a device.

What remains:
- A copy with unknown flags that is lost in three such passes, and was never valid in any read by the same daemon, is overwritten.
- The memory and the count live in the daemon. After a restart of the daemon or the device, what the earlier one had read or refused is forgotten, and three passes that lose the copy are enough again. `automatic_repair_loses_unknown_flags_only_after_three_lost_reads_and_no_good_one` runs all orders of good, failed and corrupt reads of both copies over four passes, with a restart before any of them and with another request that reads one or both copies well before any of them, and checks that a copy with unknown flags is overwritten in exactly these two cases.
- In an update trial `repair_trial` refuses a copy that cannot be read, but replaces one with a bad CRC at once. A trial starts only from two equal copies without unknown flags, so the lost copy is one that OpenDot wrote.
- The host tests inject the read errors; the same rule has not been run against NAND read errors in the guest.

| Transaction | When | Writes |
|---|---|---|
| `repair(boot)` | first, outside update trials. A boot sequence of 0, whatever the boot reason, requires two readable copies because it gives no lower bound | the newest valid copy, raw and `seq` unchanged, over the stale, invalid or unreadable one (`UBI_IOCEBCH` maps a fresh PEB, so it also cures a LEB that no longer reads). Equal `seq` with different content counts as stale on LEB 1, because U-Boot reads LEB 0 then. Refuses when the newest valid copy is older than the `seq` U-Boot booted with (`RecordOlderThanBoot`): a newer copy that now reads as invalid must not be overwritten by an older record. If the chosen sequence differs from the nonzero boot sequence by exactly 2³¹, neither is newer. Linux refuses with `RecordChangedSinceBoot` before writing either copy. This check compares the Linux choice to the boot handoff and preserves the LEB 0 tie-break when both chose it. Refuses too when the `seq` is the booted one, the boot reason says the committed slot runs, and the record names the other slot (`RecordContradictsBoot`) |
| `repair_trial(running)` | first in an update trial | Requires both copies to be readable. Checks the running build and the transition described below before replacing one stale or invalid copy. |
| `begin_update(target)` (W1) | committed boot (`trial` 0, reason `normal`, `trial-failed` or `trial-load-failed`), running slot = record's active slot, target = the other slot, boot sequence not 0 (`NoBootSequence`) | `seq + 1`, target `BOOTABLE` cleared and its build id zeroed. Returns an `InactiveSlotLease`, the only way to reach `mark_installed`. If the target is already not `BOOTABLE`, the lease comes without a write |
| `lease.recheck(store, boot)` | The boot fields and both complete records still match W1. The target remains inactive and disabled. | No write. Returns the checked target slot. |
| `mark_installed(lease, evidence)` | Repeats the lease check after image readback | `seq + 1`, target `BOOTABLE`, its build id = first 8 bytes of the rootfs SHA-256. `ImageEvidence` must show FIT readback = manifest, rootfs readback = manifest (length and SHA-256), and the system manifest inside the FIT = the rootfs |
| `authorize_trial(target, build)` | same boot conditions; both copies read again, valid and identical; target `BOOTABLE` with exactly this build id | nothing. Returns a `TrialRequest` (slot, `seq`, build identity, the reboot argument `try-a` or `try-b`), which cannot be built any other way |
| `commit_trial` | `trial` 1 with reason `trial` (a Vol+ `key` trial never commits); record `seq` = `/chosen` `record-seq`; running slot `BOOTABLE` and not active; its recorded build id = the running build; a `Proof` for this trial (below) | `seq + 1`, active = running, both slots `BOOTABLE`, `FALLBACK_ALLOWED` kept |
| `adopt_running` | after `fallback` or `both-failing`, running ≠ active, with an `OperatorApproval` and a `Proof` for this boot, running build = recorded build | `seq + 1`, active = running, the failing slot's `BOOTABLE` cleared, so the next `begin_update` may target it |
| `recreate` | both copies readable and invalid, reason `no-record`, running slot A, with a `Proof` | `seq` 1, active A, only A `BOOTABLE` (E5), `FALLBACK_ALLOWED` set so crash fallback becomes available once B is installed |

**Protecting the remaining bootable pair.** The updater calls `begin_verified_update` with the running system identity and a fresh readback of its FIT and system. It requires both full hashes and the system length to match the boot identity. The caller checks both lengths and hashes against the signed approval. In the same record snapshot used for W1, the active slot must carry the matching nonzero eight-byte system build ID. The lower-level `begin_update` only implements the record transition for callers such as the offline model. It has no evidence of the running image. Neither check guarantees that flash will remain readable after the check.

**Inactive slot writes.** W1 keeps the exact 4096 bytes of the disabled record in memory, including reserved bytes and padding. When the target was already disabled, it takes those bytes from the two matching copies. The lease also keeps the boot slot, reason, trial flag, failure count and boot sequence. A different record with the same sequence cannot reuse the lease. The boot fields alone do not identify a unique boot. The device checks the boot ID separately before the transfer.

The updater checks both copies after announcing readiness, before emptying the inactive FIT. It checks again before opening the system image for update and before writing the new FIT. Each check returns the destination slot. A failure stops the transfer before that operation. Marking the slot bootable uses the same check and consumes the lease. The checks do not replace exclusive access. A single writer must retain the store throughout the transfer, including the intervals between a check and the corresponding volume write.

**Recovery during an update trial.** A read failure can hide the only new copy after an interrupted commit. On synthetic NAND the old repair path copied sequence 2 over sequence 3 when a temporary read fault hid copy 1. Both repair entry points now reject unreadable copies during an update trial. Prefer `repair_trial` because it also checks the running build ID. The OTA simulator uses it before settlement.

The running slot must be bootable. If the previous slot is still active, the chosen sequence must match the boot handoff. If the running slot is active, the chosen sequence must be the immediate successor, including across wrap. A valid older peer in that case must match the predecessor in slot, sequence, flags, failure limit and both build IDs. Equal sequences require identical 64-byte records. A difference confined to padding follows U-Boot's copy 0 tie-break. Before changing either copy the updater reads both again. A change in the valid bytes or parse results stops the repair. An unreadable copy returns `Unreadable` without any write. The caller can retry once the read fault clears.

**Running versus committed slot.** `/chosen` carries only the running slot; the committed slot is the record's `active_slot`. `BootView` reports both. They differ in three cases, and `begin_update` refuses in all of them:
- after a fallback: the "inactive" slot is then the committed one, and both readings of "inactive" are wrong (the running slot, or a slot W1 cannot clear while it is active). `adopt_running` is the explicit way out, as section 5.5 requires an operator for it;
- in a trial, before the commit;
- when U-Boot booted an older record than Linux then reads (the simulator reaches it: a commit interrupted after its first copy, and U-Boot failing to read that copy at the next boot). The record is newer than `/chosen` `record-seq`; `repair` makes both copies say so, and an orderly reboot boots the committed slot.

**Boots that need a reboot before an update.** `begin_update` accepts only `normal`, `trial-failed` and `trial-load-failed`. After `both-failing`, `fallback-load-failed` or `manual` on the committed slot, and right after `recreate` (`no-record`), an orderly reboot (`C0`, fail count 0) gives a `normal` boot first.

A boot sequence of 0 needs the same reboot. U-Boot hands it over when it could read no valid copy, and after a trial it still reports `trial-failed` or `trial-load-failed`. Linux may read a valid record later, but nothing then shows whether it is the newest one. `begin_update`, `begin_verified_update`, the lease's `recheck`, `mark_installed` and `authorize_trial` refuse such a boot with `NoBootSequence` and write nothing. The installer checks it before it stops any service. An update of the loader is refused in the same way, before any service stops, and so are its arming and its commit ([U-Boot update](uboot-wifi-ota.md)). `repair` stays available.

**Why `authorize_trial` exists.** Linux checks both copies and the build identity before issuing a trial request. U-Boot independently checks the selected record's `BOOTABLE` bit before honoring a short Vol+ press or a trial request. Between W1 and `mark_installed` it skips the target even if a complete FIT can still be read. Without a valid record the default flags allow A only. If both copies are lost while A is being updated, the flags can no longer identify the incomplete slot. Older loaders, including the USB bench loader, lack this check. Do not rely on the Linux check alone during an interrupted update.

**`Proof`: health and remote reach of the right trial.** `commit_trial`, `adopt_running` and `recreate` take the `RunningSystem`, a `CommitLink` (a supervisor connection with a local health probe) and a `Proof` of two parts:
- `LocalHealth`: the supervisor's report (below), plus boot completed and agent up (`Unhealthy`). On a device `DeviceLink` also needs the sound card. These initial values can reject the request before any record reads.
- `RemoteConfirmation`: opaque, not copyable, and made only by `Confirmer::accept` from a valid signature of the controller. `boot_id` must match (`ConfirmationFromAnotherBoot`), every other item too (`ConfirmationForAnotherSystem`), and it must not have expired (`ConfirmationExpired`): its 60 s run from `Confirmer::statement` and end exactly 60 s later. `accept` keeps that deadline, so accepting late does not extend it.

`OperatorApproval` is still a plain value that names a boot.

**`SupervisorReport`: what `opendot-watchdogd` really did.** The supervisor writes `/run/opendot/supervisor` after every check (format in [section 5.5](mainline-uboot.md)), and `SupervisorReport::read` reads it; `read_from` and `from_parts` take other files or texts, for the tests. The fields are private and there is no default, so a missing report is an error (`NoReport`) and not a healthy value. A file that is cut short, has a line too many, is not a regular file or contradicts itself (`keepalive ok` without a feed in that check, a feed in an expired trial, a commit before its confirmation) does not parse.

All three operations need a report of this boot (`HealthFromAnotherBoot`) and refuse with `Refusal::Supervisor` unless:
- the slot and the trial flag are those of the running system (`Slot`, `Trial`);
- the check is at most 15 s old, three check intervals (`Stale`). The age is counted on from the read of the report to a reading of both clocks at a check: the first one, and the last one after the reply and the local probe. It is not counted to the write. The age comes from `/proc/uptime`, which counts on the same clock as the report;
- the board is alive and the network is up in that check (`NotAlive`, `NoNetwork`). The supervisor feeds through its tolerance, so feeding alone says nothing about health;
- the driver accepted the keepalive of that check (`NotFeeding`, `KeepaliveFailed`).

`commit_trial` also needs that no keepalive failed since the supervisor started (`KeepaliveFailedEarlier`), that the trial has not expired, that the supervisor's deadlines of 300 s and 900 s are the ones this crate knows, and that `R` was latched before 300 s (`Deadline`, `Expired`, `NotConfirmed`, `ConfirmedTooLate`). Only `commit_trial` has a limit on uptime: it refuses with `TooLittleTime` unless the uptime (the check's uptime plus the report's age counted on) is at most 840 s, inclusive, at the first reading of both clocks and at the last one, after the reply and the local probe. `COMMIT_RESERVE` = 60 s are meant to stay for the two copies and the message before the supervisor ends an uncommitted trial, but the limit is a rule about that last reading and not about when the copies are written (see "What this guarantees"). `adopt_running` and `recreate` run in boots without the 900 s deadline and have no such limit. One failed keepalive therefore costs the trial, which is the safe side: the update can be tried again.

**The file alone does not allow a commit.** A report is true for the moment of its check only. When the writer dies and the next keepalive fails, the file still shows the last healthy check, and no age limit closes that gap. So the file is only the first, cheap refusal, and each of the three operations asks the supervisor itself before it writes:

1. Both clocks are read (`SupervisorLink::now`), and the signed confirmation and the file's report are checked as above.
2. Both copies of the record are read and the new record is encoded. This may take any time.
3. A new random nonce goes to the supervisor as `check <nonce>` ([section 5.5](mainline-uboot.md)). It answers at its next regular check, after the keepalive of that check, with the nonce and the result. The question never causes a check or a keepalive.
4. The answer is refused when it takes more than `LIVE_TIMEOUT` = 8 s, one 5 s interval and 3 s for the check (`NoReply`, `LateReply`), when it carries another nonce or a check that began before the question (`OldReply`), or when it does not parse (`MalformedReply`). Without a supervisor there is nothing to ask (`Unreachable`).
5. After the reply, `CommitLink::check_local` must check boot completion, the sound card and agent availability again for the running system. Failure or missing evidence refuses the write (`Unhealthy`). The caller reads both clocks again. The eight seconds include the probe. The 15 s report age, the 840 s limit of `commit_trial` and the 60 s of the signed confirmation are judged at this last reading, so they include time spent probing.
6. The first copy is changed. This may start any time after the last reading, and no time is promised for either write. Nothing is asked until both copies are written. An interrupted write is finished by `repair_trial` and then `settle_trial` in an update trial (see below), and by `repair` in other boots.
7. `commit_trial` only: when both copies are read back and equal, `committed <nonce>` goes the same way. The supervisor takes it at its next check, which lifts the 900 s deadline. That check handles the message before it compares the clock with 900 s: a message taken by the check that first finds 900 s passed still counts, a later one does not. With a check every 5 s, the check at 895 s is the last one that feeds an uncommitted trial, and the check at 900 s is the first one that does not feed it unless it took the message.

Time is measured on `CLOCK_BOOTTIME` (`/proc/uptime`) and on `CLOCK_MONOTONIC`, and the larger difference counts separately for record reads, the exchange and the local probe, so time in which only one of them ran is not lost. A clock that goes back, or a start before the report was read, is refused (`ClockWentBack`).

**What this guarantees:** at the last reading of both clocks before the first change, the driver had accepted a keepalive after the last read of the record and at most 8 s before the last check, the supervisor reported healthy in a report at most 15 s old, the subsequent local probe succeeded, and the signed confirmation had not yet reached its 60 s, counted from `Confirmer::statement` and not from its acceptance. For `commit_trial` the uptime at that reading was also at most 840 s. **What it does not:** anything after that reading. The first change may start later than the reading, the second copy later still, and the message after both; nothing bounds a delay of this process, a failure of a service, or a write that takes longer than the watchdog leaves. The 60 s reserve of `commit_trial` is what was left at the reading, not at the write, and a commit admitted at 840 s can still miss the 900 s check (see below). The supervisor requests 30 s from the hardware watchdog and the value in force is not measured on hardware ([section 5.5](mainline-uboot.md)), so no time, such as 22 s, is promised to be left at the check or at the write. A failure after the check ends as a power cut does, with none, one or both of the new copies, each one whole; that is the assumption that one LEB change is atomic ([Simulation is not a power-cut test](#simulation-is-not-a-power-cut-test)). Any root process could take the socket's name once the supervisor is dead, or keep the supervisor busy with other questions; the second only denies the commit. The probe and the first write are separate operations. A service can fail between them.

**After the commit.** `CommitReport::settled` says whether the supervisor took the message of step 7. An error there leaves the committed record on flash. If the supervisor has not taken the message by the check that first finds 900 s passed, it stops feeding the watchdog for good, whether the message was lost or reached it only after that check. A message taken by that check still counts. Only the simulation in `tests/bound.rs` shows the late case: a write that follows a check at 840 s and is paused until the check at 900 s has run commits both copies and ends with `NotSettled`, while the same write paused until 895 s is settled by the check at 900 s. A later watchdog reset uses the committed record. A lost reply alone does not tell the caller whether the supervisor received the message. `adopt_running` and `recreate` run in boots without the deadline, send nothing and return `Ok`. An uncertain write (`outcome_uncertain`) never sends the message.

`settle_trial` sends it again, for an updater that died after the commit or got no answer. It cannot revive a trial that the supervisor ended at the check that first found 900 s passed without having taken the message: the answer is then `NotSettled`. It writes nothing, and needs a trial boot whose record, in two equal copies, is the direct successor of the one at boot and names the running slot and build (`NotCommitted`, `RecordChangedSinceBoot`, `BuildMismatch`). After a crash between the copies `settle_trial` refuses with `RecordsDiverge`. An updater that starts in an update trial therefore calls `repair_trial`, then `settle_trial`, and only on `NotCommitted` goes on with the trial. It must not take a failed or missing answer as a failed build before the next boot has shown which slot is committed.

`SupervisorSocket` implements `SupervisorLink` for the exchange and for `settle_trial`. The socket alone cannot authorize a write. The simulator supplies its own probe. Linux callers can use `DeviceLink` with the image service.

### Device health before a write

The final init script `S99opendot-boot` atomically publishes the current kernel boot ID in `/run/opendot-boot-completed` and removes it on stop. The image build checks the script is last in the start order. The marker shows that init reached that point. Buildroot's `rcS` can continue past a failed service, so the marker alone says nothing about the health of individual services.

A Linux updater can call `DeviceLink::health(&running)` on its link to collect the initial `LocalHealth`. The same link provides the supervisor exchange and the mandatory final probe. Each local probe requires a single regular marker for this boot, runs [the encrypted service check](home-assistant.md#checking-the-local-encrypted-service) with a clean environment and a two-second helper budget, then rereads the running system identity and marker. A device without a provisioned API key cannot pass. Its callers are `opendot-boot-reach` and the device controller of `bootctl-ubi`.

**Sound card.** If the device tree has a `/sound` node, the probe also requires a card with the name `mt-snd-card` in `/proc/asound/cards` and otherwise refuses with `Unhealthy(Sound)`. A MAX98396 that fails its checks stops the registration of the whole card, microphones included ([amplifier probe](amp-probe.md)), while the agent still answers. Such a trial gets neither `R` nor a commit, so the supervisor stops feeding at 300 s and U-Boot returns to the previous slot. The check says that the card is registered. It opens no PCM and does not show that the microphones or the speaker work. A device tree without `/sound`, such as the one of the QEMU guests, skips it. A unit whose amplifier fails for good keeps its committed system but can no longer commit an update. The controller does not know this in advance: it starts the trial, records `trial_failed`, and then refuses that build for every unit (`build_failed`) until the operator allows a retry. The control service answers only `refused unreachable`. `opendot-boot-reach` names the failed check (`Sound`) on standard error while the trial still runs, and `/proc/asound/cards` of the previous slot shows whether the unit had already lost its card. The installer does not refuse to update a unit without a card, because the update may carry the driver that repairs it.

**ARM64 guest test.** Build `opendot-agent` and the `opendot-bootctl` integration test `device` for `aarch64-unknown-linux-musl` in release mode. In a disposable initramfs use `tools/agent-health-guest.sh` as `/init`, the test executable as `/test-device`, the agent as `/usr/bin/opendot-agent`, and the overlay's supervisor script and completion script at their image paths. Include BusyBox and its libraries, shell, core utilities, awk, grep, base64, ln, mount, ifconfig and poweroff. Provide empty mount points for proc, sys, dev, tmp and run, and an empty `/etc/opendot`. Use a QEMU virt kernel with device tree, procfs, sysfs, tmpfs, IPv4 and Unix sockets, `-nic none`, the single kernel argument `opendot.health=1` alongside the console settings, and a host timeout. The test generates its own key and synthetic boot inputs. It uses only loopback, with a synthetic MAC file.

Add two static ARM64 executables to the disposable initramfs. From the repository root, with `ROOT` pointing to its staging directory, build the watchdog daemon with the board simulator and the U-Boot selection driver.

```sh
CC=aarch64-linux-gnu-gcc sh tools/build-ota-sim-supervisor.sh "$ROOT/supervisor" -static
board=bootloader/u-boot/src/board/opendot/cannoli
aarch64-linux-gnu-gcc -static -std=c11 -O2 -Wall -Wextra -Werror -I "$board" \
    bootctl/tests/oracle/driver.c "$board/opendot_ab.c" -o "$ROOT/oracle"
```

**Controller in the guest.** The guest starts with a synthetic trial already running. It creates one order using a fixture for the previous boot ID and the running build as the target. For every exchange a controller thread opens the ledger and sends a fresh challenge over loopback TCP through `remote::decide` and `remote::answer`. The device reads both records from the test store and signs its statement. The test reopens the ledger after the reply. A request to confirm must produce a valid signature while leaving the order open. A final report must close that same order only after both records agree. The controller and device use test keys. This checks neither issuance of the order before a reboot nor reachability from a different machine.

Before each agent stall case the guest obtains a valid confirmation for a different boot ID with the same build, slot and sequence. The commit must refuse it before asking the supervisor and without writing either copy. It also obtains a confirmation for its own boot using an in-memory copy with a different failure limit but the same sequence. Presenting that proof against the original store must fail before the live check with zero writes. The guest then obtains a fresh confirmation using the original store. For each trial slot the guest pauses the agent after the first supervisor request and before the reply. The final encrypted probe must fail with both record copies unchanged. The daemon exchanges messages over its Unix socket. The test advances the simulated board clock in five-second steps after the exchange and compares the daemon's report with watchdog keepalive calls.

| Scenario | Expected result |
|---|---|
| Healthy agent and valid controller confirmation, no timely reachability marker | Commit refuses with `NotConfirmed` before a live request or either write. The marker first appears at 300 s. The last feed is at 295 s and expiry remains latched at 305 s. The C selector returns to the previous slot on a simulated watchdog reset. |
| Agent remains paused | Last feed at 895 s, trial expired at 900 s and still expired at 930 s. U-Boot selects the previous slot with `trial-failed` on a simulated watchdog reset. |
| Agent resumes before retry | Two record writes and a successful settlement. Feeding continues through 930 s. U-Boot selects the new slot on both watchdog and orderly resets. |
| First `committed` message lost after both writes | Repair finds consistent copies and a second settlement succeeds without another write. The same feed and slot checks apply. |

In this configuration the C selection code reads the resulting in-memory records. The test models the warm reset register, assumes both slots load and uses a synthetic reachability marker with a loopback controller. It does not reboot the guest, exercise physical watchdog hardware, write NAND or verify FIT signatures. These cases count as zero hardware trials and zero power cuts. Both agent profiles previously passed the six agent stall cases in ARM64 QEMU. Delaying expiry by five seconds in a scratch daemon failed the 900 s assertion. A scratch build omitting the final local probe incorrectly committed the trial and failed the earlier guest check.

**Repeat on synthetic NAND.** The `health` integration test in `bootctl-ubi` runs the same eight cases against Linux UBI, four more with a separate writer process and five manual recoveries. It uses a separate initramfs and the lab's loopback kernel. Use an empty absolute output directory, the kernel from `build-kernel-net.sh` with its matching configuration, the Buildroot target tree and a staged ARM64 agent. The builder copies only the BusyBox binary and two libraries from that tree. It takes the service scripts from the overlay and generates no persistent keys. It requires the ARM64 musl Rust target, cached crates, jq and the ARM64 GNU C cross compiler.

```sh
export LAB_NET_OUT="$WORK" LAB_NET_IMAGE="$KERNEL" LAB_ROOT=root-health
sh bootctl-ubi/lab/build-health-guest.sh "$BUILDROOT_TARGET" "$AGENT"
LAB_LOG=health.log LAB_TIMEOUT=420 sh bootctl-ubi/lab/run-net.sh health
```

The two unconfirmed trials exercise a separation between the signed response and the supervisor's own observation. A working local agent, an available network in the simulated board, and a valid signature over the current boot and record still leave the trial unconfirmed. The test samples the report at 295, 300 and 305 seconds and verifies the last keepalive in the board event log. A scratch supervisor accepting a marker exactly at 300 seconds failed this assertion. The test advances the simulated board clock without changing guest or host time.

Run `health` alone. Each case formats the synthetic device, seeds two copies in the first two logical eraseblocks of `cache` and clears the operation log. In the six trial and five recovery cases with an agent stall the first failed probe must leave the log empty. A successful retry must change each copy exactly once. Each change produces a volume identifier header, a 4096-byte data write, an erase and an erase counter header. Recovery of a lost settlement must add no operations. The test compares the live records with the bytes read after detaching and reattaching UBI, then feeds those bytes to the U-Boot C selection code. It checks all 124,803 other data pages per case and detaches the device. A scratch build that rewrote an identical copy after the failed probe was caught by the extra header write even though the bytes still matched.

**Manual recovery on synthetic NAND.** The guest starts from a synthetic handoff. The C selection code must independently reproduce it from the initial record copies, starting with a zero register and chaining the returned register through simulated watchdog resets. Each case uses a new controller ledger, an in-process signed recovery exchange with synthetic operator input and the running agent’s encrypted local probe.

| Handoff | Initial state | Required result after an orderly restart or cold start |
|---|---|---|
| `fallback` on A or B | Other slot active, sequence 2, three counted resets | Adopt the running slot at sequence 3 |
| `both-failing` on A or B | Other slot active, sequence 2, seven counted resets. Reset six still selects the active slot. | Adopt the running slot at sequence 3 |
| `no-record` on A | Two readable zero-filled copies, sequence 0 | Recreate A at sequence 1 |

The driver injects one I/O error and one uncorrectable ECC error before confirmation, one per copy. The controller must refuse both. After a fresh approval, the guest reverses the error types and repeats the injections during the device’s own check. Each attempt must fail before a write. Adoption must also reject a signed record with a different failure limit at the same sequence. In all five cases, stopping the agent after the live supervisor request must leave both copies untouched. Resuming the agent and obtaining fresh approval must produce exactly two changes, with only the running slot bootable and crash fallback enabled.

The C code checks the copies read after reattachment. The guest also constructs both possible one-copy updates in memory and checks which copy wins. A simulated watchdog reset immediately after adoption at count seven still reports `both-failing` at count eight on the adopted slot. With the count cleared first it reports a normal boot at count one. Register retention is modelled. Both slots are assumed loadable. These checks do not execute the bootloader’s flash reads, FIT verification or reset hardware.

**Interruption between the two copies.** For each trial slot a child process obtains fresh local and remote proof and starts `commit_trial`. The child signals the parent only after sending its live health request. The parent then samples the clock and runs a supervisor round. This keeps the simulated check time from preceding the request. The child writes copy 1 and verifies its readback. At the call to change copy 0 the child signals the parent and waits. The parent checks that another writer cannot open the volume, kills the child with SIGKILL and waits for it to exit. It reopens the volume, checks the NAND log and reattaches UBI. Copy 0 must still have sequence 2 and copy 1 must have sequence 3. The C selection code already picks the new slot on a simulated watchdog reset. The supervisor has a stricter requirement. `settle_trial` must refuse with `RecordsDiverge` and leave both copies untouched.

| Case | Expected result |
|---|---|
| `split` | Repair changes only copy 0. Both copies retain sequence 3 across another reattach. Settlement succeeds without a third write and feeding continues through 930 s. |
| `unsettled` | No repair. The supervisor last feeds at 895 s and reports expiry at 900 s. Both records remain unchanged and U-Boot still selects the new slot. |

For both trial slots and both recovery cases, the guest also injects four read failures, one per copy in each of the two reads before repair. The driver reports I/O and uncorrectable ECC errors. Every refusal must preserve sequences 2 and 3 with no additional writes, including across reattachment. Both profiles passed all 32 injections in total.

A scratch build allowing settlement from the newest readable copy alone failed the premature settlement check. Another scratch build rewrote the current copy during repair and failed the two-write limit. The interruption targets a process after a complete, verified write. It does not simulate loss of power during a NAND operation.

On 20 December 2026 both the default and HTTPS agents passed eight in-memory trial cases and, in separate ARM64 QEMU guests, twelve trial cases and five manual recoveries each on synthetic NAND. In both directions each unconfirmed trial reported zero changes and unchanged copies across UBI reattachment. The host checks a separate result for each trial, including the selected slot, expiry and retry outcomes. All 40 injected read errors in manual recovery led to refusals with no writes. Removing the signed header comparison in a separate build made the first adoption test fail because the agent check ran before the required record refusal. The kernel, UBI implementation, agent and watchdog policy run in QEMU. The storage medium, watchdog device, network conditions and boot identity are simulated. The guest controller sees `Undecided` after a writer dies between copies. Only the repaired and settled case then reports `Committed` to that controller. No firmware is installed, and this test contributes zero physical power cuts.

The [combined build through patch 0016](audio.md#combined-build-through-patch-0016) also passed the ten trial and five recovery cases with its default agent. The guest copies of the agent, BusyBox, `S99opendot-boot` and `opendot-agent-supervise` matched the files extracted from that SquashFS byte for byte. QEMU used the lab kernel and a separate initramfs. This checks those components together without booting the packaged FIT.

**Reachability (`R`) is separate from commit.** The supervisor must observe the empty `/run/opendot/reachable` marker before 300 s to keep feeding the trial up to 900 s (section 5.5). The transaction library learns this from the supervisor report. A signed confirmation is valid until 60 s after the device issued the statement it answers (`Confirmer::statement`), not after its acceptance, and it does not create the marker. `commit_trial` needs both.

The optional `trial-reach` feature of `bootctl-ubi` builds `opendot-boot-reach --stdio` for lab use. The caller must authenticate and authorize the session separately. The command has no listener and the boot ID alone authenticates nobody. Send exactly `reach ID\n` followed by EOF over a pipe or socket within ten seconds. Use the current trial boot ID as 32 lowercase hexadecimal digits. Require successful exit and exactly `ok ID\n`. This acknowledges the marker only. Wait for the supervisor report to establish that it was seen in time.

The command checks the running trial, boot completion, local agent and supervisor. The report must match this boot and slot, show healthy feeding and be at most 15 s old, accounting for both uptime and monotonic time. The marker resides in a root-controlled tmpfs directory. Repeated requests preserve an existing empty, single-link regular file. After the supervisor records reachability the command refuses to recreate a missing marker. It refuses an unconfirmed trial at 300 s and all trials at 900 s or after commit. The helper has no A/B write step and is excluded from both the default and observer images.

**After a failed trial** the updater calls `begin_update` again, which clears the failed slot's `BOOTABLE`, so a later fallback cannot land on an image that failed its trial (WallView holds a failed version for the same reason).

## Identity of the running system

Three sources, each naming something the others cannot:

| Source | Item | Why it can be believed |
|---|---|---|
| U-Boot, `/chosen` | slot, boot reason, trial, fail count, record `seq` | U-Boot decided them; the DTB is only a carrier |
| U-Boot, `/chosen/opendot,fit-sha256` | SHA-256 of the FIT, so of kernel, initramfs and DTB together | U-Boot hashes what it boots. **Implemented in `63a902e`, which is merged; deployed nowhere**, see below |
| stage 1, `/etc/opendot/running-system` | length and SHA-256 of the SquashFS | stage 1 hashed the volume against the manifest inside its own kernel before the mount ([Buildroot](buildroot.md), "System binding") |
| kernel | `boot_id` | random for each boot |

`RunningSystem::read` joins them and refuses when the stage 1 file is missing, malformed, from another boot or for another slot, when its policy is not `uboot`, and when `fit-sha256` is missing, not 32 bytes or zero. There is no partial identity. Nothing is taken from the `cache` record (it is not signed; `commit_trial` compares the record with the running system, never the other way round), from an image's own version string or from a hash userspace computes over `boot_X`: that volume may have changed since U-Boot read it.

**Same root file system, another kernel.** The SquashFS hash does not tell two FITs apart, and builds that differ only in the kernel, the DTB or the slot policy of stage 1 can share one SquashFS. A build is therefore a `BuildIdentity`: FIT SHA-256, SquashFS length and SquashFS SHA-256. The record has room for 8 bytes per slot and keeps the start of the SquashFS hash; so `mark_installed` and `authorize_trial` cannot tell from the record which FIT is in the slot. The confirmation of the trial does.

**No circular dependency.** SquashFS, then its manifest in the initramfs, then the `Image`, then the FIT, then the FIT's hash. No step needs a later one: the FIT hash is in none of the files, it is measured at boot and listed beside the FIT in the update. That is also why stage 1 cannot supply it: a kernel cannot contain the hash of the FIT that contains it.

**What U-Boot must hand over.** `opendot,fit-sha256` is specified in `docs/mainline-uboot.md` section 5.6. Commit `63a902e`, which is merged, sets it in `opendot_boot` (run in the U-Boot sandbox, see "Real U-Boot and stage 1 output"); no U-Boot on a device does. Until it is deployed, `RunningSystem::read` ends in `NoFitIdentity` on every device, and `commit_trial`, `adopt_running` and `recreate` cannot be called. That is intended: nothing commits without proof. `repair`, `begin_update`, `mark_installed` and `authorize_trial` need only `BootInfo`.

**What it does not prove.** Root on the running system can write the stage 1 file and lie to the updater. The identity is measured by verified code (U-Boot, stage 1) but reported by the system under trial, and the device key lies in storage that the same system can read; there is no hardware root of trust and no attestation. So it catches a mix-up, a wrong pair, a stale or foreign answer, not a malicious image: keeping those out is the job of the FIT signature (PR #24), without which whoever writes `boot_X` also chooses the manifest.

## Remote confirmation

Ed25519 (`ed25519-dalek`, strict verification) and nonces from the kernel (`getrandom`). The device has its own key and knows the controller's public key; the controller knows each device's public key. No keys are in the repository, the tests use constant ones.

| Step | Direction | Bytes |
|---|---|---|
| query | controller to device | 32, a nonce |
| statement | device to controller | 256 + a 64-byte signature by the device |
| confirmation | controller to device | 64, a signature by the controller over the same 256 bytes |

Version 2 uses little-endian integers. The first 192 bytes retain the previous field offsets. In order they hold the device public key (32 bytes), controller nonce (32), device nonce (32), `boot_id` (16), slot (1), boot reason (1), fail count (1), standing (1), sequence at boot (4), SquashFS length (4), FIT SHA-256 (32), SquashFS SHA-256 (32) and a recovery flag (1) followed by three zero bytes.

Bytes 192–255 contain the exact 64-byte record header, including the CRC and reserved bytes, when both complete 4096-byte copies are valid and identical. Otherwise all 64 bytes are zero. The receiver checks the record format and CRC for any nonzero header and derives the expected standing from the header and the running identity. A contradiction invalidates the statement. A zero header requires `Undecided`. A zero header alone cannot authorize recovery.

Byte 188 is 1 only for a non-trial `no-record` boot of A at sequence 0 with **both** copies fully readable and invalid. It is 0 for every other observation, including short reads and I/O errors. The device checks this signed flag and checks both copies again before recreation. This binds the approval to the condition of the copies. The invalid bytes themselves may differ after an interrupted write. Upgrade both peers together. Earlier v2 readers reject flag 1 and earlier senders always send 0, so a mixed pair cannot authorize recreation. Ordinary trial messages and the on-flash format are unchanged.

Both signatures cover the full body. Their respective prefixes are `opendot device statement 2\0` and `opendot trial confirmation 2\0`. Version 1 peers cannot participate. Change the simulator and controller together with no open attempt. The ledger and NAND formats are unchanged.

- The confirmation names every item because it signs all of them, and the device checks one signature against the statement it holds in memory.
- The device holds a statement for one confirmation, for 60 s on the monotonic clock counted from `Confirmer::statement`. The deadline is exclusive: the statement has expired at exactly 60 s. `Confirmer::accept` passes the same deadline on to the `RemoteConfirmation`, so accepting late does not extend it. The controller's query has its own, separate 60 s counted from the query. A new statement replaces the pending one on the device, and a new query the pending nonce of the controller. A wrong signature does not consume the statement, so garbage cannot block a real confirmation; a flood of queries can, which costs the trial and never commits it.
- It is held only in the updater's memory. A restarted updater has no pending statement, and a restarted device has another `boot_id`.
- `standing` says what the two copies of the record say about the running slot: `Committed` (1) only when both copies were read, are valid and identical, name it and hold its nonzero system build ID; `OtherSlot` (0) when both are identical and name the other slot; `Undecided` (2) for everything else, such as one unreadable copy or two different ones. Any other value does not parse. Before a trial commit the device requires its freshly read, agreed header to match the confirmed header byte for byte. A change at the same sequence also requires fresh confirmation. The bytes after the header must agree between copies but are outside the signature.

### Single exchange over TCP

`bootctl::remote` takes ownership of an already connected stream. Use a trusted channel. Signatures protect the statement and confirmation, but the exchange discloses boot information and does not authenticate a query or a stop request.

1. The controller sends the eight bytes `ODBOOT2\n` followed by its 32-byte challenge.
2. The device reads the two copies, returns the 320-byte signed statement and shuts down its write half. The controller requires EOF immediately after the statement before evaluating it.
3. `observe` leaves the ledger alone and sends byte 0. `decide` calls `Controller::receive` and sends byte 1 followed by the 64-byte signature for `Reply::Confirm`, or byte 0 for any other successful reply. The controller shuts down its write half. The device requires EOF after this exact response before accepting a signature.

Use `remote::decide_with_reach` to require an independent acknowledgement before sending the confirmation. It calls `Controller::receive_with_boot` and passes the verified trial boot ID to the caller's reachability check only for `Reply::Confirm`. The caller must bind the second channel to the same device, authenticate it, bound its I/O and check the exact response. Failure withholds the signature and sends byte 0 followed by EOF if the connection still permits it. The device must start a fresh exchange to retry. The callback shares the original socket budget and must enforce its own timeout. The original `decide` has no such check.

Each peer has one ten-second socket budget across all fragments. This does not interrupt a blocking storage operation. An error ends the exchange and discards the challenge. A lost reply can follow a durable ledger change. Inspect the ledger and request a fresh statement before retrying.

`answer` only returns an optional proof. The caller still needs local health, a live supervisor check and a matching current record for `commit_trial`. Use a new exchange to observe the result. The library starts no listener and implements no remote write command.

The host suite runs under `cargo test --locked -p opendot-bootctl --test remote`. The ARM64 health guest exercises the same exchange with the supervisor and synthetic NAND.

### Read-only boot observation

For an independent check without a controller signing key or ledger, the ARM64 health guest runs two separate processes. Both use IPv4 loopback only.

1. `opendot-boot-observe SEED_FILE` takes a raw 32-byte device seed from a root-owned regular file with mode 0600 and one link in a trusted directory. It rejects a final symlink. It prints an ephemeral port and waits up to 30 seconds for one connection. The guest supplies a disposable test key in RAM. The default image omits the executable.
2. `opendot-ota-controller observe-boot PUBLIC_KEY_HEX PORT` takes the independently pinned public key in lowercase hex and a decimal port. It allows five seconds to connect. Each side then has a ten-second socket budget.
3. The client sends `ODREAD2\n` and 32 fresh random bytes, then closes its write half. Only after a complete query and EOF does the server read the running identity, open the validated cache volume read-only, read both raw copies twice and check the target and running identity again. A short read, an I/O failure or a change aborts the exchange. This path still requires the synthetic NAND guest. Matching reads cannot exclude concurrent writes between samples.
4. The server sends one 320-byte signed statement and closes its write half. It uses the v2 body with the separate signing context `opendot boot observation 2\0`. It never creates a pending confirmation. The trial controller refuses this signature even on a matching challenge. The client checks EOF, signature, device key and challenge before printing one JSON line.

The output includes `boot_id`, `slot`, `reason`, `fail_count`, `boot_seq`, `current_seq`, `standing` and the running `build` (FIT hash, system length and system hash). A successful query may still report `undecided` with a null current sequence when copies are invalid or disagree. Compare the build against a trusted release separately. A committed standing alone establishes neither the success of a particular order nor agent health.

The guest checks both slots before interruption, with a split record and after repair. It checks unchanged record bytes and NAND operation counts at every observation on clean media. The observer opens the volume read-only and issues no writes. On writable UBI, a read reporting corrected bitflips can still cause the kernel to schedule scrubbing and relocate a physical eraseblock. Do not assume zero physical writes on real NAND. The lab uses no router, real NAND or power cuts. Production still needs persistent device enrollment and a trusted path to the device.

The health guest injects both kinds of ECC fault on each record copy while running each slot. An uncorrectable read must yield no JSON, a failed observer and a failed controller. A second read independently checks for `EBADMSG`. With correctable bitflips the observer must return the expected signed sequence, only the affected physical block may move, and both records must remain byte-identical across UBI detach and reattach. The two relocations per slot are logged as `scrubs=2` alongside `record_changes=0`. These synthetic tests do not count as hardware trials.

### Optional read-only Cannoli observer

The default observer still requires the synthetic NAND guest. A separate opt-in build can read the A/B records on the read-only OpenDot Cannoli layout. The [Buildroot option](buildroot.md) installs the executable and [notices](agent-notices.md) in the system SquashFS. It adds no init script, listener or key. It refuses on the installed system with the [write guard](buildroot.md#writes-to-nand), whose MTD 7 is writable. The stock-loader profile cannot supply the required identity and is refused at build time. Build and verify this image on Linux with Docker and `qemu-aarch64` available.

```sh
OPENDOT_OUT="$PWD/out/observer" OPENDOT_LOCAL_DIR=/nonexistent OPENDOT_BOOT_OBSERVER=1 tools/build-image.sh
sh tools/check-observer-image.sh out/observer/build 1
```

The check extracts the program and notices from SquashFS, compares them with the build outputs and exercises argument rejection under QEMU user mode. It checks init scripts and the reserved seed paths. A stale `etc/opendot/boot.seed`, `etc/opendot/observe.key` or `run/observe.key` in the target tree stops the image build even if it is a dangling symlink. This is not a general scan for private data. No seed belongs in the image or build inputs. An operator must supply a separate per-device seed at runtime and pin the corresponding public key independently. Never reuse an OTA approval key, API key or test fixture.

On 20 December 2026 a clean offline Buildroot build at `c534671` supplied the baseline. The same output directory was reused with the build scripts at `6fd88ef` for all four profiles, before support for passing a seed over stdin. The host used the cached builder image, Buildroot checkout, downloads and Cargo registry, with networking disabled and no local settings.

| Profile | SquashFS bytes | SHA-256 |
| --- | ---: | --- |
| Default | 6782976 | `9225add4113c456355080d74c50cfff3ba5d6b3f23014d444c2eb021396435c7` |
| Observer | 7098368 | `6a8f6d7219d04ca02ca41ce5e0955635f84318639dc5ecb41a21b83ccb90435d` |
| HTTPS | 7274496 | `9c221d8731531fac726abae937560c62f9e97287133f287f9a3f094a3b61f166` |
| HTTPS and observer | 7589888 | `f47be93a15e8d98785c2aa7ce326843005a9ac5e70c3d78df8cadb59d1cdf2ae` |

Both returns to the default profile reproduced the baseline kernel, DTB, SquashFS and manifest checksums. Comparing the extracted system directories with and without the observer found only the executable and its notice file added. The observer binary had SHA-256 `769aff9dfc53d21b338e21d86df5d91e3af51ff59ee8dff1352384ff0868a2c7` with either agent profile. The executable extracted from SquashFS passed the [linked Core checks](#home-assistant-boot-sensor) on both slots in the synthetic NAND guest, including 80 Core assertions. This exercised the packaged executable inside the lab kernel. No complete Cannoli image was booted on an Echo.

To build only the standalone program, use a separate directory to keep the default artifact.

```sh
CARGO_TARGET_DIR="$PWD/target/cannoli-observer" cargo build --locked --release --manifest-path bootctl-ubi/Cargo.toml --target aarch64-unknown-linux-musl --features cannoli-read-only --bin opendot-boot-observe
```

The bounded form is `opendot-boot-observe --cannoli-read-only SEED_FILE [--samples COUNT]`. The ordinary invocation still uses the guest path even with the feature enabled. By default the observer accepts one IPv4 loopback request within 30 seconds. With an explicit count of 2 to 16, the process shares one 300-second acceptance deadline across all connections. Each exchange has a separate ten-second socket budget. The client, signed challenge and seed requirements are the same as for [read-only boot observation](#read-only-boot-observation).

The observer pins the running identity and storage target when starting a session. Each request must match that identity, pass fresh storage checks and obtain a fresh sample. In a bounded session the first failed exchange ends the process even if requests remain. Home Assistant needs at least two requests for configuration and setup. This bounded process requires a new session and a new connection to the chosen port after expiry or failure. It provides no unattended enrollment or persistent endpoint.

For monitoring across repeated polls, the same feature build accepts a separate mode.

```sh
opendot-boot-observe --cannoli-read-only SEED_FILE --listen-loopback PORT
```

Choose a decimal port from 1024 through 65535 without leading zeros. The process binds only IPv4 loopback, prints the port on success and handles one connection at a time until stopped. It never falls back to another port. A malformed query or disconnected client ends that exchange. The controller generates a fresh challenge on every request. Identity, storage and signing errors terminate the service. Check the cause before starting another instance. With the same port and enrolled key the controller can stay running across this restart.

Each process allows at most 16 sampling attempts in any rolling 300 seconds. A complete request consumes a place before the storage read, even if sending the answer then fails. Incomplete requests consume no places. While full, the service drops new connections without reading storage. Expiry is per sample on the monotonic clock. Restarting resets the window. This limits repeated reads within one process and provides no lifetime wear guarantee.

Local clients can request signed observations and occupy the listener. Keep this endpoint in a trusted network namespace. The observer authenticates its responses and does not authenticate clients. There is no network listener outside loopback, service manager or automatic remote transport. Startup reads the seed once. Stop the process before replacing the key.

Before opening the seed or listening, the observer requires a valid OpenDot U-Boot handoff with stage 1 identity and the exact two compatible strings from the Cannoli device tree in order, UBI device 0 attached to MTD 7, and the partition name, offset and geometry from the board layout. MTD flags must be exactly `0x0` and UBI must report `ro_mode=1`. This is stricter than the stage 1 test of the writable bit alone. A differently flagged kernel needs a fresh review. The installed-system DTB with a writable `ubi0` ([write guard](buildroot.md#writes-to-nand)) is such a kernel: there the flags are `0x400` and `ro_mode` is 0, so this observer refuses to start until its checks are changed and reviewed for that layout. The cache must be healthy dynamic volume 11 with 20 eraseblocks of 258048 usable bytes. Its device number must use the same nonzero major as UBI 0 and minor 12.

The observer checks the target again after the query, immediately after opening the character device and after reading both record copies twice. A changed target, short read, read error or inconsistent repeat prevents a signed response. Two stable but divergent records still report an undecided standing. The observer never attaches UBI, requests a writable descriptor, confirms a trial or changes a record. The writer continues to require the synthetic guest.

This assumes trusted kernel interfaces, device nodes and running identity. The layout identifies a board family. A separately enrolled key and independently pinned public key are necessary to identify one device. The checks cannot detect a change that is undone between samples. A stock-loader boot lacks the required U-Boot handoff. This observer is outside the no-USB migration procedure.

Host tests exercise the board match, the 22 required sysfs attributes and partial, failed or changing reads. In the ARM64 health guest the default build rejects the option and the enabled build rejects QEMU before listening. A separate test checks the synthetic guest identity, then isolates its mount namespace and supplies only the board compatibility property from a fixture. The storage checks use the guest kernel's actual sysfs attributes, UBI implementation and character device. The guest prepares the two records on synthetic NAND before the read-only test.

For each slot, the enabled observer must refuse the writable partition, then sign an observation after the simulated partition is registered read-only and UBI reattached. A two-request session must accept the first challenge and refuse the second when the fixture changes just the FIT hash in the simulated boot handoff. The changed identity is valid in isolation and still uses the original boot ID. The guest restores the fixture before the following checks. The controller checks the signature, boot ID, slot, both sequences and standing. Next the continuous observer survives a truncated request and a wrong protocol header, each followed by a verified response. Reattaching the partition writable must end the process on the next query without producing an observation. After restoring read-only storage, the guest starts a fresh process on the same port. The first 16 complete probes must succeed despite an intervening disconnected request. Probe 17 must fail while the process remains live. The checker requires no NAND changes during these queries. Setup and reattachment are outside those measurement windows. No device tree or mount on an Echo is changed. This does not demonstrate a successful observation on physical hardware.

The local ARM64 run on 20 December 2026 passed both slots, including refusal after the change to writable storage. It also passed the ten trial and five recovery scenarios. The separate Core test with a loopback peer passed 66 checks including scheduled recovery.

### Verify a stored slot against a signed release

The optional Cannoli observer can check the contents of one slot independently of the boot records. This is useful after a refused install or rollback, when the running identity alone cannot tell whether the retained files are readable. The default observer rejects this command. No signing seed, listener or controller session is involved.

```sh
opendot-boot-observe --cannoli-read-only --verify-slot "$SLOT" "$APPROVER_HEX" "$SEQUENCE" "$VERSION" "$APPROVED_FILE"
```

Choose `a` or `b`. Obtain the Ed25519 approver public key (64 lowercase hex characters), positive decimal approval sequence and version independently from trusted release records. Use the signed approval list for that release as a regular file. Do not select the trusted inputs from the files under examination. The sequence must match exactly. The tool has no persistent sequence history, so a caller supplying an old sequence can check an old release. The result relies on the approver issuing one list per sequence and the local environment being trusted.

After checking the board and read-only attachment, the command verifies the list signature and selects the named package. It checks the UBI volume names, sizes, device numbers and update and corruption flags. It opens both character devices read-only and hashes exactly the signed FIT and system lengths with a 64 KiB buffer. Bytes after the signed lengths are outside this check. It rechecks the volume identities and attachment and compares the approval file contents again. Changes that are undone between checks may escape detection.

Exit status zero and a single line such as `verified slot=a approval=7 version=1.0 fit_bytes=4096 system_bytes=4096` indicate that both digests matched. A rejected input, unreadable page or mismatch fails with no success line. Check each slot against its own expected version. This result is local and unsigned. It does not determine the running slot, check the boot record, grant permission to boot, verify the bootloader's FIT policy or repair any data. Only the signed boot observation modes require the OpenDot U-Boot handoff described above.

The ARM64 lab uses a disposable approver and signed 4096-byte samples from each volume. It checks the opposite slot, wrong key, altered signature and body, version and sequence mismatches, malformed arguments, signed length limits, incorrect digests and uncorrectable FIT and system reads. It also checks refusal on writable storage and successful verification after restoring the read-only attachment. The guest compares the raw records, block map and flash mutation log.

### Provisioning an observation key for one session

A trusted Linux provisioning host can create a dedicated Ed25519 observation key for one device. Choose a new directory under a private, trusted parent outside the checkout, image inputs, controller state and Home Assistant configuration. Do not use shared writable paths. Keep the parent and its ancestors stable. The operator must trust the provisioning host because it retains a copy of the signing key.

```sh
umask 077
opendot-ota-controller init-boot-key NEW_DIR
```

The command reserves the new directory with mode 0700. It refuses an existing directory, file or link, including a dangling link. It writes two regular files with mode 0600. `boot.seed` contains 32 random binary bytes from the OS. `boot.pub` contains the corresponding 64 lowercase hex characters and one newline. Only the public line goes to standard output on success. Creation is exclusive, but the pair is not a single filesystem transaction. A failure can leave a reserved directory or an incomplete pair. Do not use it or retry in place. Check for an interrupted enrollment before creating another directory. Store the public key in the adapter and the Home Assistant entry independently of any response from the device.

In the optional Cannoli build the operator can replace the seed path with `--seed-stdin PUBLIC_KEY_HEX`. This works for one request, `--samples COUNT` and `--listen-loopback PORT`. The process accepts a pipe or socket only. After checking the board it waits up to ten seconds for exactly 32 raw bytes and EOF. It verifies the derived public key before opening a listener. A regular file redirected onto stdin, a terminal, a short or long input, a missing EOF or a different key fails startup. For a root-owned seed file use the original file argument and its mode and link checks.

The device-side command for a bounded session is shown below. Supply the seed through an independently authenticated, confidential, non-interactive channel with a pinned device identity. Verify the destination before sending any bytes. Matching the public key inside the observer cannot protect a seed sent to the wrong host. Disable terminal allocation, tracing, core dumps and recording of input. The public key is the only key material permitted on the command line.

```sh
opendot-boot-observe --cannoli-read-only --seed-stdin PUBLIC_KEY_HEX --samples 8
```

Use the reported loopback port through a trusted transport. The observer writes no seed file. It holds the signing key in process memory until exit. There is no memory locking or guaranteed erasure. After a restart a trusted sender must supply the seed again. For replacement, stop the old process, retire its pin in both consumers, then enroll a fresh key and verify a signed observation. A compromised provisioning host or recipient can impersonate the device while its public key is trusted. This procedure supplies an observation identity only. It grants no confirmation or update authority.

The host suite exercises concurrent creation and preservation of existing files. The ARM64 health guest creates a disposable pair in tmpfs for each slot, checks the public line, removes the files and verifies a fresh signed reply using the matching pin. It refuses a redirected file, a short seed, trailing data and a mismatched pin. The standalone guest also holds a pipe open after byte 32 and requires a timeout. The Core relay retains its independent fixture pin and pipes its corresponding test seed to the continuous observer on each start. The relay never carries private bytes. No production transport, persistent device storage or physical Echo is exercised.

On 20 December 2026 the observer built with stdin support had SHA-256 `67195ce9fcab86f87425bb3e8c8fc39f08e1363f5699793b64bfc21764ddca05`. Extracted from the 7,135,232-byte observer-only SquashFS, it passed all 80 Core checks in the ARM64 lab. Both slot fixtures recorded zero NAND writes during enrollment and sampling. Rebuilding with the observer disabled reproduced all four default image checksums.

### One observation per SSH connection

The Linux lab adapter can serve the same Unix socket using a fresh OpenSSH process per request. This requires the optional U-Boot image with the observer installed, a trusted SSH server with a stable independently verified Ed25519 host key, and an account restricted to the observer command. Use a disposable setup until the server and account restrictions have been verified on the target. Nothing here provisions SSH access on a board.

Use the absolute path of the dedicated directory from `init-boot-key` for PRIVATE_DIR. Add a dedicated non-interactive SSH client key as `identity` and exactly one line `opendot ssh-ed25519 BASE64` with a final newline as `known_hosts`. BASE64 is the verified host public key blob. All four files must be regular files with one link, mode 0600 and the same owner as the 0700 directory. Protect the entire path from concurrent changes, including while OpenSSH reopens the files. Keep this directory outside Core. Share only the private socket directory. Stop the adapter before changing the SSH pin or replacing credentials.

```sh
opendot-ota-controller serve-boot-ssh SOCKET PUBLIC_KEY_HEX PRIVATE_DIR USER IPV4 PORT
```

The adapter pins the host under the alias `opendot`, ignores external SSH configuration and agents, and requests no terminal or forwarding. The only remote command is `/usr/bin/opendot-boot-observe --cannoli-read-only --query-stdin PUBLIC_KEY_HEX`. After SSH authentication the remote command receives the observation seed and a fresh 40-byte query on stdin followed by EOF. The observer accepts exactly 72 bytes on a pipe or socket within ten seconds. It checks the public pin and query header, samples once and emits one signed 320-byte response. This design trusts both endpoints with the observation key. It cannot prove the integrity of a compromised host or recipient. Never reuse a confirmation or release key.

The adapter requires a successful exit, exact framing, a matching challenge and a valid signature. It allows five seconds for connection and fourteen seconds overall for the exchange. On failure it returns `unavailable` without retrying or serving a previous response. The next refresh starts independently. Killing the local client does not guarantee a stuck remote command has stopped. One adapter allows 16 attempts per rolling 300 seconds, including failures. Restarting it resets that in-memory limit. Run one adapter per device.

The OTA workflow runs `python3 -IB tools/test-boot-ssh.py PATH_TO_CONTROLLER` with temporary keys, a loopback OpenSSH server and a synthetic signing peer. The ARM64 health and Core guests separately require two valid stdio responses per slot, rejection of malformed input and writable storage, and zero recorded writes. On 20 December 2026 the observer extracted from the optional SquashFS (binary SHA-256 `44f609d35e0ec99f6ebbe8b59612e3b87e938db4429d893bae88ebe99b12aaae`) passed these guest checks and the Core relay passed 80 checks. Rebuilding without the option reproduced the four default checksums. The Core relay used the existing loopback protocol. A separate workflow step runs the same SSH test with `--core` using the three static executables in the same directory as the controller and the pinned Core image. Core runs without network access and receives only the adapter socket and public pin for this device. The adapter and disposable OpenSSH server run on the host. Six challenges cover setup, replay, a foreign signature and two recoveries. All 15 Core checks passed locally, including removal of stale attributes on both refusals. The SSH peer here is synthetic. These tests do not exercise Dropbear or an SSH connection to an Echo.

### Read-only slot verification over SSH

The Linux controller can check the contents of a retained slot without putting an approval file on the device. Use this diagnostic after a refused rollback or before deciding whether a stored build is intact. The optional observer image and an independently trusted host pin are required. No image installs a client key for this operation. The default observer refuses the command.

Use a separate non-interactive SSH identity for each slot on each device. In a trusted private parent, provide a dedicated directory with mode 0700 containing only `identity` and `known_hosts` as described above. Neither `boot.seed` nor `boot.pub` is needed. Use a server-side forced command with a literal slot and a trusted release approver public key, and deny terminal access and forwarding. For example, the command for slot A after substituting the 64 lowercase hex characters is

```sh
/usr/bin/opendot-boot-observe --cannoli-read-only --verify-slot-stdin a APPROVER_HEX
```

Obtain the slot, key, expected approval sequence and version from independent records. Give the controller the path to the signed approval list on the controller host. Keep the directory, host pin and inputs stable for the whole run.

```sh
opendot-ota-controller verify-slot-ssh "$PRIVATE_DIR" "$USER" "$IPV4" "$PORT" \
    "$SLOT" "$APPROVER_HEX" "$SEQUENCE" "$VERSION" "$APPROVED_FILE"
```

The controller checks the signed list and the requested release before starting SSH. It sends a single line containing the positive decimal sequence, one space and the version, then LF, the exact signed list (at most 16 KiB) and EOF. The remote command includes only the selected slot and public pin. The observer accepts a pipe or socket, allows ten seconds for input and verification, checks the signature and release again and measures the signed lengths on read-only UBI. The streamed list stays in memory. The controller gives SSH five seconds to connect and allows 180 seconds overall for the command. A timeout does not ensure the remote reader has stopped.

Success requires exit status zero and exactly one matching line with the slot, approval sequence, version, both lengths, both SHA-256 digests and the approver key. Compare the exit status as well as stdout. A mismatch or incomplete exchange fails with no success line. The result relies on the authenticated SSH host and trusted observer. It is not a signed boot observation, a guarantee of freshness on a compromised host or authorization for a trial. There is no stored minimum sequence. An old approved list can be checked if the operator supplies the old sequence. A successful read does not lift a rollback block or alter any job.

Run `python3 -IB tools/test-boot-ssh.py PATH_TO_CONTROLLER --slot` for the controller side with a real loopback OpenSSH server and a synthetic command. It checks both slots, the maximum request size, local refusals before connecting, disagreement in each reply field, framing, command exit, host pin changes and recovery. The separate ARM64 test exercises the actual observer through Dropbear.


### Packaged SSH server in the ARM64 lab

The Image workflow keeps a temporary observer-enabled SquashFS during pull request builds and manual observer builds. It extracts the actual server, key generator, musl runtime, account information and observer into a copy of the isolated health guest. It builds a separate `dbclient` from the same configured Buildroot sources. The client and disposable keys stay out of the product image. The guest kernel has only loopback, the emulator has no network interface and Docker has networking disabled.

To repeat after building the network lab kernel and static BusyBox health guest, set `LAB_QEMU_IMAGE` to the local lab image and use a fresh lab output directory containing `root-health`. Save the optional SquashFS before rebuilding the default image.

```sh
sh bootctl-ubi/lab/prepare-dropbear.sh out/build "$OBSERVER_SQUASHFS"
LAB_ROOT=root-dropbear LAB_LOG=dropbear.log LAB_TIMEOUT=600 sh bootctl-ubi/lab/run-net.sh health
```

On each slot the guest starts Dropbear on loopback with password login and forwarding disabled. A temporary authorized key restricts the session to the one-shot observer with its pinned public key. The client asks to run `/bin/false`. A successful signed response therefore requires the forced command. After two fresh responses the client changes its host pin and must refuse before authentication. Restoring the pin must yield a third valid response. The test stops the server, removes the credentials, and checks both raw record copies and the synthetic NAND write log.

A second disposable key forces the local slot verification command. The device fixes the slot, approver, approval sequence, version and list path in the command. No signing seed is sent. The SSH client again requests `/bin/false`. It must receive the exact success line, then a failure with empty standard output when the guest substitutes a valid list for the opposite slot, then success after restoring the list. The SSH session authenticates the endpoint. The printed verification result carries no independent device signature.

A third key forces the streaming verifier for that slot and approver. After removing the local approval file the guest sends a valid request, a different slot's signed pair, a wrong sequence, an extra byte and the valid request again. Both successful replies must match the controller's complete expected line. The three failures must return status 1 and no stdout. The guest checks that the approval file remains absent, the boot record copies stay unchanged and the NAND log shows zero writes during observation.

During the interrupted-writer test the parent runs `remote::decide_with_reach` against the writer holding the UBI store. The writer answers two fresh challenges over loopback TCP. The parent takes the trial ID from each verified statement. A separate restricted key forces `/reach --stdio` in the Dropbear guest. The standard guest uses a pipe. A stale ID must fail before either exchange.

The harness simulates a lost acknowledgement by returning a connection error after checking the first successful marker reply. The writer must receive no signature. The watchdog sees the marker and the next authenticated exchange must preserve the marker inode. Both checks require unchanged record copies and zero synthetic NAND writes before the parent releases the signature. The writer then uses the second proof for the actual commit attempt. After the first verified record write the parent kills the writer, removes the marker and verifies that the helper refuses to recreate it or change either record. The test uses a local controller and synthetic boot order. It does not exercise a production OTA service or a wireless connection.

On 20 December 2026 both the default and HTTPS agents passed the pipe checks on A and B in ARM64 QEMU, each with 12 trial cases and five manual recoveries. The default agent also passed all 12 trials and five recoveries with Dropbear, including both forced reachability checks with zero recorded writes. This run paired the freshly built helper with cached lab binaries for Dropbear, dbclient and the observer. It did not rebuild the system image or access physical hardware. A separate Core observation run passed 80 checks. The host refused extra arguments and non-pipe input, and refused a complete request without EOF after 10 s. The image checker accepted the archived default and observer images and rejected a scratch copy containing the helper.

The signed retry test passed on both slots with the default and HTTPS agents over pipes and with the default agent over Dropbear. Each run passed 12 trial cases and five manual recoveries. The SSH run reused Dropbear and the streamed approval observer from the archived image described below with a freshly built helper and writer. A scratch controller that sent the signature despite a failed reach check failed the host test because the device received a proof. A separate Home Assistant Core run passed 80 observation checks across the two interrupted commits. The Core relay retains its own synthetic marker setup and does not participate in the lost acknowledgement test.

The guest runs both slots' deadline tests before the lengthy read-only observer checks because all cases share the kernel uptime. With the previous ordering the second slot could already be past the 300 s deadline when the unconfirmed test started. No trial deadline was extended.

The local offline observer image with streamed approvals had SquashFS SHA-256 `ab584f4b30e112d6757aca17fc33bb1c000f2b02e940245948b16f4992ca0996`. The extracted observer (`4aa6892e55c9cbe749add5ab4a6e01e45ea2f0de5b66e3112bf32883a4e0e11e`) passed the forced commands on both synthetic slots. Disabling the optional observer reproduced all four checksums of the default build. The host test independently sent a 16 KiB list with a 64-byte version and the maximum u64 sequence. A list one byte larger failed before connection.

The server is launched explicitly under the test init. This verifies the packaged programs with a disposable client and synthetic storage. It does not exercise the stage 1 key import, the production init script, a real wireless connection, or the host OpenSSH client talking directly to Dropbear. The observer remains opt-in and has no automatic startup.

On 20 December 2026 the local offline Buildroot run produced an observer SquashFS with SHA-256 `2a81bd01793a1cb55ba4f5e1a4d4f45dc11d185e844093974b44b30cfa0c1f41`. The guest observer matched the extracted binary byte for byte (SHA-256 `25928fc7acdada2f1c1b1b180b3aa47ff1c265ccca2a44f8157aba693a60d178`). Both slots passed the direct and forced SSH checks with zero observed writes during verification. The health suite passed ten trials and five recoveries. A separate Home Assistant Core relay run passed 80 checks.

On 20 December 2026 a separate simulation at `f2e31cb` ran the Dropbear health suite with the observer taken from the observer-enabled SquashFS built from that commit (SHA-256 `22faff85c1da4564c7804cdcaf379c009b15b86e3eb00d75ce302526dc0bfafe`). The extracted observer had SHA-256 `702e702b2e1700fc4a901cf5d3bc82627458909a7e73bf28ddcd8f142d5f5e48`. The guest used Dropbear and the observer from that image, a newly built `dbclient`, and the health guest and lab kernel reused from earlier runs. The slots were synthetic with a declared system size of 4096 bytes, the boot identities were placeholders, the guest had only loopback and no FIT was booted. The saved log (SHA-256 `7a1540ab784def9b38a3ac4de89472b6044cbd98454e404f9f62395758272040`) ends with `LAB health ok trials=12 recoveries=5`, followed by `LAB PASSED` and the guest powering down.

On each of slots A and B the controller's reach exchange over Dropbear refused a stale ID, withheld the signature after a lost acknowledgement, confirmed on the retry and refused a missing reach, with zero writes before the commit. Each slot also logged three signed replies over Dropbear with a wrong host refused and recovery after the pin was restored, two forced slot checks, two streamed approvals, a wrong pair refused and zero writes. An unconfirmed trial was refused a commit at the 300 s deadline with zero writes, and the Cannoli ECC cases changed no record. This run is separate from the runs above and is not added to their counts. It did not use Home Assistant Core. The limits above still apply: the server is launched explicitly by the test init, and the run does not exercise the stage 1 key import, the production init script, a wireless connection or a host OpenSSH client. No hardware gate changes.

### Home Assistant boot sensor

Use the independent `opendot_boot` integration for read-only lab observations. It creates one diagnostic sensor per device and has no update entity, install action, controller signing key or ledger. The [OTA integration](ota-home-assistant.md) is separate. This interface is for supervised testing with synthetic NAND. It is absent from the Echo image.

1. Copy `custom_components/opendot_boot` to the corresponding directory under the Home Assistant configuration root and restart Core. Create a private `opendot_boot` directory under the configuration root for Unix sockets. Run the adapter as the same user as Core and keep that directory inaccessible to other users. Anyone able to replace the socket can supply false readings. Core trusts the local adapter for signature verification.
2. In the isolated guest run `opendot-boot-observe SEED_FILE --samples 8` with a disposable lab seed. This optional mode accepts 2 to 16 connections on one ephemeral loopback port with a shared 300 s deadline for accepting connections. It reads a fresh identity and record for every request. Any failed exchange ends the process. The default remains one connection within 30 s. Each accepted exchange has its own ten-second socket budget.
3. In the same network namespace as that loopback port run `opendot-ota-controller serve-boot CONFIG/opendot_boot/bench.sock PUBLIC_KEY_HEX PORT`. Replace CONFIG with the configuration root accessible to the adapter. Core only needs the shared socket directory. Use a public key pinned independently of the connection. Wait for `ready` after the socket starts listening with mode 0600. The socket accepts one `observe` line per connection. Each request triggers a new challenge. No cached sample is returned. A second simultaneous connection is dropped.
4. In Settings, Devices & services, add **OpenDot Boot**. Enter `bench` and the same 64 lowercase hex digits. The name starts with a lowercase ASCII letter, followed by at most 31 lowercase letters, digits or underscores. Configuration checks the pin and setup requests a second fresh sample. Core polls every minute. A manual `homeassistant.update_entity` refresh also consumes a sample.
5. The sensor reports `committed`, `other-slot` or `undecided`. Its attributes include both sequences, slot, boot reason, failure count, boot ID and build identity. A failed refresh makes the sensor unavailable and hides the previous attributes. A split record can yield a fresh `undecided` sample. A consistent record with a mismatched running build can also yield `undecided` with a known sequence. Never use sensor state to authorize a write.
6. Stop the adapter after the session. Stop the observer if still running, remove the disposable lab seed and remove only the unused socket. The adapter can reclaim a stale socket on restart. If a bounded observer chooses another port, restart the adapter with the new port. A continuous observer can reuse the configured port.

**Reconfigure** in the menu of the entry changes the name of the socket, for example after the adapter moved from `bench.sock` to `kitchen.sock`. The new socket is probed with the pinned key of the entry, and the name must not belong to another entry. The key cannot be changed: another key is another device and another entry. The entity and its history stay. The title follows the name unless the operator has changed it.

**Example.** An automation that tells the administrator when a session stays without a decision. It only informs; no automation may write because of this sensor.

```yaml
triggers:
  - trigger: state
    entity_id: sensor.opendot_bench_boot
    to: undecided
    for: "00:05:00"
actions:
  - action: persistent_notification.create
    data:
      message: The boot record of bench is still undecided.
```

**Diagnostics** hold the state of the entry and the last observation. The public key, the boot ID, the name, the title and the unique ID are replaced by `**REDACTED**`. The slot, the sequences and the two build hashes stay.

**Remove** the integration by deleting the entry in Settings, Devices & services, then `custom_components/opendot_boot`, and restart Core. Nothing on the device changes. Each entry is one device, so nothing is left over.

**If the sensor is unavailable** or the form reports an error: `cannot_connect` means no fresh observation (the adapter is down, the socket has another name or user, the observer has ended or the device is unreachable), `invalid_answer` an answer outside the protocol, usually another version of the adapter, and `wrong_device` an answer for another public key. The state recovers with the next good answer.

The state of both integrations against Home Assistant's quality scale, and their tests, are in [ha-integrations-quality.md](ha-integrations-quality.md).

The `boot` mode of `tools/ha-ota-check.sh` exercises Core and the real Rust adapter against a loopback test peer with a disposable key. The test stops the TCP peer while leaving the adapter and entity running, then restores the same port. A sample signed with a different key must leave the sensor unavailable. The scheduled poll must restore the sensor from a fresh statement signed by the original key without restarting the adapter. The OTA lab includes this mode in `all`. Separately, the ARM64 health guest uses the same adapter and the real observer across a split commit and repair. Neither test runs Core against physical NAND or establishes device reachability through a router.

The [linked update series](ota-rounds.md#home-assistant-controlling-the-ubi-guest) uses the separate `opendot_ota` integration and the pair guest. It adds no write operation to the boot sensor.

### Observing an interrupted ARM64 commit from Core

After the OTA lab builds the health guest and static host binaries, run the following from the repository root with the pinned Core image available locally.

```sh
LAB_QEMU_IMAGE=$(cat target/ci-ota-tools.id) sh bootctl-ubi/lab/run-ha-boot.sh target/x86_64-unknown-linux-gnu/release
```

The two containers have no external network. A temporary Docker volume holds the QEMU serial socket. Core connects to the local observation adapter over a Unix socket. A test relay carries its 40-byte challenge and the guest's 320-byte signed response as hex over the serial console. The relay has only the fixture public key. The observer inside the guest reads the running identity and the two UBI copies for each challenge. Neither the serial link nor the sensor can order or confirm a trial.

The lab runs two independent fixtures per slot in one kernel boot, first A and then B. Configuration and setup issue two distinct challenges to the same Cannoli observer on A. The same Core entity receives all subsequent refreshes. The relay requires a fresh challenge every time.

| Fixture and point | Sensor | Boot sequence | Current sequence |
|---|---|---|---|
| Cannoli with the partition read-only | `other-slot` | 2 | 2 |
| Partition reattached writable while the observer waits | `unavailable` | absent | absent |
| Partition read-only again, fresh observer | `other-slot` | 2 | 2 |
| Separate interrupted trial before the writer starts | `other-slot` | 2 | 2 |
| Writer killed after changing one copy | `undecided` | 2 | null |
| Copies agree after repair | `committed` | 2 | 3 |

The [Cannoli fixture](#optional-read-only-cannoli-observer) uses real Linux UBI over synthetic NAND with a test board property. The guest uses the continuous observer on port 26174. When storage changes it must close the connection without a statement and exit with an error. The relay passes EOF to the controller. Core must mark the entity unavailable and discard every previous boot attribute. The lab starts a new observer and routes the next request to the same port. The new response must verify against the original pin and identify the same guest boot. The NAND log must show zero writes during each query.

The separate interrupted trial uses the default observer. Its last sample precedes supervisor settlement and describes only the record. The guest checks rejection of early settlement, successful settlement after repair, two logical record changes, unchanged unrelated data and UBI detach.

On 20 December 2026 the linked Core run on the local runner passed 80 checks with 13 distinct challenges, 11 verified answers and two expected refusals. The continuous ARM64 observer SHA-256 was `b34f4d6d585a366669b0cacc0b9f0563cdd603e0d07c0e95f164c66f7e4d06a8`. The 13 challenges count the Core relay only. Direct loopback probes separately exercise connection loss and the rolling sample limit. This lab covers signed observations and recovery of the sensor in isolation. It does not measure a hardware power cut or household network outage.

## The controller and failed builds

`Controller` runs on the remote side. An `Order` says what is expected before the device reboots: device key, the `boot_id` it starts from, slot, `seq` and `BuildIdentity`. The build must come from the release manifest, not from the device.

`begin` writes the order to the ledger first, so a controller that crashes still knows about the attempt. It refuses while an attempt on that device is open, and when the same build has failed on any device. `receive` then judges a statement with a valid signature and the nonce of the last query (each nonce answers once, within 60 s):

| The device reports | Answer |
|---|---|
| the ordered slot and build, ordered sequence at boot and in storage, standing `OtherSlot`, reason `trial`, a new `boot_id` | the confirmation |
| the ordered slot and build after a new `boot_id`, standing `Committed`, either the ordered trial with its original sequence or a normal boot with the next sequence (including wrap) | `Committed`, attempt closed |
| the ordered slot and build, or the old slot, after a new `boot_id`, standing `Undecided` | `Undecided`: no confirmation, the attempt stays open |
| the old slot while both copies name the ordered one, reason other than `fallback` and `both-failing` | `CommittedNotRunning`: the attempt stays open, and an orderly reboot boots the committed slot |
| the ordered slot and build, but another `seq` or reason | refused, the attempt stays open |
| still the boot it started from | `NotYet` |
| another boot on the old slot while both copies name the old slot, or a `fallback` or `both-failing` boot there with a decided record, or another build in the ordered slot (a wrong FIT and system pair) | `Failed`, attempt closed |
| after `Committed`: `fallback` or `both-failing` on the other slot | the build counts as failed after all |

After the ledger records success, a fresh report for the same slot and build must still show that both copies agree on that slot and its build ID. Otherwise the controller answers `Undecided` and preserves the historical outcome. It refuses a `both-failing` boot of that slot. A subsequent install can advance the record before the next order, so this historical check does not pin the sequence.

While the order is open, a confirmation requires the current sequence to equal the ordered sequence. Both `Committed` and `CommittedNotRunning` require its immediate successor, including wrap. All three require the ordered slot to be bootable with the expected nonzero system build ID in storage. The boot sequence of the old slot can predate a repair, so it does not gate `CommittedNotRunning`. A mismatch leaves the order open. The guest checks the exact successor bytes independently after reattachment.

**An unclear commit.** The commit writes one copy, checks it, writes the other and reads both again. Whoever did not get its answer knows nothing, so neither side concludes anything from the silence, and neither repeats the commit or the trial. The next signed statement decides:

| The commit stopped | What the copies hold | After `repair` in the next boot |
|---|---|---|
| before the first copy is valid | old and old, or old and invalid | the old record: the old slot runs, `Failed` |
| after the first copy | old and new | the new record in both: the new slot runs, `Committed` |
| after both copies, before the answer | new and new | nothing to repair: `Committed` |
| a copy cannot be read | one known copy | `Undecided` until both can be read, or until `repair` has written them |

A device whose commit returned an uncertain error must run `repair` before it states anything else. When the failed write has made the volume read-only, that is possible only in the next boot. If neither U-Boot nor Linux can read the only new copy in that boot, the old record is the newest one there is: `repair` restores it and the trial counts as failed. The old slot is then the active one, which is safe, but the confirmed build is not.

**Refusal before restart.** After a definite refusal on the trusted simulator link, the controller issues a fresh challenge. `record_refusal` requires the exact open order and a statement from the original boot, running the opposite slot in a committed state with a normal, trial-failed or trial-load-failed reason. Both bootable system IDs and the current sequence must match. A different boot, stale response, split copies or a changed sequence cannot close the attempt through this path. The statement attests to boot and record state. It does not sign the refusal reason.

The controller persists `not-started` before returning the refusal. This terminal outcome neither blocks the build nor authorizes another boot. The optional final field of a `not-started` line holds the reported reason. The controller writes it in the same replacement as the outcome, after validating the signed response. Only known diagnostic codes are retained. Other reports become `other`. The parser rejects extra fields on any other outcome and unknown codes in the ledger. The ledger header is unchanged and old lines without a reason still load. Older readers reject the extended line, so keep a compatible controller when upgrading. Signed statements, confirmation messages and NAND records are unchanged.

**A failed build is not repeated by itself.** It stays refused, across restarts of the controller, until an operator calls `allow_retry` for exactly that build. `abandon` closes an open attempt as failed, whether the device stays silent or is reachable with an undecided boot record. It cannot undo writes or recall a confirmation, so the device may still run the new build, or confirm it after its record is repaired, and the operator checks the reported version and committed state. An intact old pair does not mean that a rollback offer is available. The reason is not known to the controller, so an outage of the network during the trial, or a power cut between `begin` and the trial, also needs the operator. A fixed kernel over the same SquashFS is a new build and is allowed; so is a rebuild of the same source that comes out with other bytes, which the ledger cannot recognise.

The ledger is a text file, replaced as a whole (new file, `fsync`, rename, `fsync` of the directory) under a lock. A missing, damaged or locked ledger is an error, never an empty one; `create` is a separate call and does not overwrite. After a failed write the controller refuses further changes until the ledger is opened again.

`observe` reads a signed statement without judging an attempt, so that a caller can show what a device runs; it confirms nothing and closes nothing. `admissible` says whether `begin` would refuse an order, before anything is written to the device.

`confirm_recovery` signs for `adopt_running` and `recreate`: only for the reasons `fallback`, `both-failing` and `no-record`, with `boot_id`, slot and build given by the operator. It never signs for a trial. Adoption requires a matching boot sequence and a bootable running slot with the correct nonzero build ID while the other slot is active. The device compares the signed header with the current one under exclusive access. Repair divergent copies first, then obtain a fresh confirmation.

`monitor` returns the observation and any mismatch with the latest committed order from a single verified statement. For a committed build, a signed `fallback` or `both-failing` boot on the other slot records `Failed` before returning the observation. This is the same rule as `receive`, including when the copies disagree. Other boot mismatches remain diagnostic. Monitoring never closes an open trial or cancels an explicit retry.

`confirm_recovery` applies that same rule before checking the operator’s selection. A mistaken selection gets no signature, but the verified failure remains recorded. A ledger write error prevents approval. Reopen the ledger and request fresh evidence before trying again. A lost approval can be requested again without removing the block on the failed build. A `no-record` boot alone gives no evidence that a specific build failed. Review any open order separately before recreation. Explicitly abandoning an order marks its build failed and a subsequent retry needs approval. Reboot in an orderly way after either recovery before starting another update.

## The file backend

`FileStore` exists to run the transactions over something that survives a process and has the real geometry, without a device. A volume is a directory with one regular file per LEB, `leb-00` to `leb-19`, 258,048 bytes each (5,160,960 in all, as `cache`), and a `lock` file.

| `cache` on Linux 6.12.120 | `FileStore` |
|---|---|
| `UBI_IOCEBCH` on LEB 0 or 1, 4096 bytes | `change` takes LEB 0 or 1 and exactly 4096 bytes; anything else is refused before any file is touched |
| UBI writes the new data to a free PEB; the old PEB stays mapped until it is complete | `leb-NN.new` is written in full and synced, then renamed over `leb-NN`, then the directory is synced |
| after a cut, attach keeps the old PEB unless the new one has a newer `sqnum` and its data CRC is right | `open` deletes a leftover `.new`; a torn `.new` is never read as the LEB |
| the unwritten rest of the LEB reads as `0xFF` | the rest of the file is `0xFF` |
| an unrecoverable write error turns the whole UBI device read-only | a failed `change` makes the store refuse every further `change` (`IoError::ReadOnly`) until it is opened again; reads go on |
| LEBs 2–19 are not touched | there is no call that writes them, and none that writes the whole volume; `create` only makes a new directory |

It refuses to be pointed at a device: paths under `/dev`, `/sys` and `/proc` after resolving links, a volume directory that is itself a link, and a LEB that is not a regular file of the right size. `lock` admits one writer at a time (`Busy`).

## Interoperability with U-Boot

`tests/c_oracle.rs` compiles `bootloader/u-boot/src/board/opendot/cannoli/opendot_ab.c` unchanged with the host `cc` (`-Wall -Wextra -Werror`, or `$CC`), together with `tests/oracle/driver.c`, and feeds the same synthetic vectors to C and Rust. All must agree, line by line:

| Vectors | Count |
|---|---|
| CRC-32 over 0–199, 4095 and 4096 bytes | 202 |
| record parse: the C test's golden record, short buffers, erased and zeroed LEBs, every single-bit flip, every value of bytes 4–7 and 12–15 with a fixed CRC, `seq` edges, 20,000 random valid-CRC records, 2,000 random buffers | 24,575 |
| records encoded by Rust (`seq` 1, `0x80000000`, `0xFFFFFFFE`, random) parsed by C | 5,000 |
| copy choice: validity × `seq` edges around 0, `0x7FFFFFFF`/`0x80000000` and the wrap, `next(seq)` both ways, 50,000 random pairs | 50,420 |
| `od_decide()` and three `od_load_failed()` calls: 23 `OD_STATE` values × fail count 0–15 × key × 217 records (invalid, and active 0–2 × flags 0–7 × `max_fail` 0–8), foreign register bits, every 97th at EL3; and every `OD_STATE` 0–255 × fail count × key × active slot | 264,144 |
| reason names | 12 |

For every U-Boot decision that boots, the `/chosen` properties it would write are parsed by `chosen::BootInfo` and must come back unchanged, so no decision of the C code is rejected by Linux. The same C also decides every simulated restart. The driver's `B` command parses both stored copies, selects, decides and repeats `od_load_failed()` while a slot does not load, as `cannoli.c` does. Its result must equal the Rust model's, and the simulation goes on with the register value the C returned. `od_read_record()` itself is not compiled (it needs U-Boot's UBI); the driver does what it does, the first 64 bytes of each LEB and a read error as an invalid copy.

A one-character mutation of the Rust model (`fc >= max_fail` to `>`) fails the decision test.

## Simulated interruptions

`tests/sim.rs` runs a whole update on a simulated device (two record LEBs in `MemStore`, `NONRST_REG2`, the two slots' images) with the `uboot` model and the real C side by side as the loader: repair, W1, writing the inactive slot, `mark_installed`, `authorize_trial`, `reboot try-Y`, the trial with its `Proof`, `commit_trial`, an orderly reboot. At every boot it asserts that a valid copy exists, that a slot with a partial image is never `BOOTABLE` in any valid copy (W1), that every `BOOTABLE` slot holds the build the record names, that U-Boot never chooses a fallback into a partial slot, and that U-Boot never stops. The simulated updater resumes from what the record says; when the running slot is not the committed one outside a trial, it checks that `begin_update` refuses and reboots.

The fault set, each injected at one store operation: a power cut before a change, after it, or torn after 0, 1, 4, 8, 12, 13, 14, 16, 40, 60, 62, 64, 2048 or 4096 bytes; a failed write that did or did not land; a write that lands corrupt in the record or in the padding; a failed, corrupt or short read (also during readback). A write fault that falls on a read, or a read fault on a change, has no effect; the tables count those runs separately.

| Test | What is injected | Runs |
|---|---|---|
| `every_fault_at_every_store_operation_of_an_update` | every fault at each store operation of a clean update (plus two after it), for start `seq` 1, `0x7FFFFFFF`, `0xFFFFFFFC`–`0xFFFFFFFE` and either active slot. Each interrupted run is recovered six ways: after a power-on reset (`NONRST_REG2` cleared) or a crash (register kept), each with U-Boot reading both copies or failing to read copy 0 or copy 1 (skipped when the other copy is not valid, two faults at once); then the update is resumed to the end | 9,360 (the fault took effect in 6,720; 5,120 interrupted; 19,640 recovery boots with a U-Boot read error; 500 boots where U-Boot booted an older record than Linux then read) |
| `any_fault_during_recovery_from_a_power_cut` | after a first cut (torn at 13 bytes, or after the change) at each operation, every fault of the set at each operation of the recovery | 61,256 (49,476 effective) |
| `interrupted_adopt_running_leaves_old_or_new` | every fault at each operation of `adopt_running` in a fallback boot, then a power cut | the record is the old one (A, `seq` 20) or the new one (B, A not `BOOTABLE`); `repair` makes the copies equal |
| `interrupted_recreate_leaves_no_record_or_the_new_one` | every fault at each operation of `recreate` | no valid copy (retried) or the new `seq` 1; slot A boots with `seq` 1 |
| `power_cut_while_writing_the_inactive_slot` | cut with a partial image | X boots, Y not `BOOTABLE` |
| `committed_slot_crashing_while_inactive_slot_is_partial_never_falls_back` | 20 crashes of X, then `reboot try-Y` onto the partial image | always X; fail count saturates at 15; the request is ignored before loading Y (`normal`) |
| `an_unmarked_slot_is_skipped_even_with_a_loadable_fit` | request Y, press Vol+ or do both after W1 with both images readable | X boots normally in both directions |
| `unhealthy_new_image_rolls_back_and_is_disarmed` | a trial that is never confirmed | X, `trial-failed`, Y no longer `BOOTABLE` |
| `crash_after_commit_before_reboot_boots_the_new_slot` | crash right after a commit in the trial boot (`OD_STATE` still `Y3`) | Y boots normally, fail count 1 |
| corrupt or stale copies at rest | bit flips, an older copy across the wrap | U-Boot uses the other copy; `repair` restores it without changing the record |

`tests/file.rs` repeats the important part on `FileStore`, reopening the directory at every restart, so that only the files carry the state:

| Test | What it shows |
|---|---|
| `every_fault_of_an_update_recovers_from_the_files_alone` | 11 faults at each store operation of an update, `seq` 1 and `0xFFFFFFFD` (the update crosses the wrap), A to B and B to A, recovery after a power cut and after a crash: 2,176 runs, 1,768 effective, 1,536 interrupted. Every one ends in the new build, and LEBs 2–19 keep their content and their inode |
| `a_cut_after_each_step_leaves_the_state_the_c_code_is_expected_to_boot` | a cut at each store operation of W1, `mark_installed`, commit, adoption and disarming. The expected copies and slot are written down in the test, not taken from the Rust model, and the C code must choose them: 1,260 checks, with the register cleared, `C0`, `E0`, and for a commit also the trial state |
| `repair_agrees_with_the_c_choice_for_contradictory_and_invalid_copies` | pairs of valid, invalid, equal-`seq` but different, and wrapped copies: the record `repair` spreads is the one the C code chose |
| `an_unhealthy_trial_rolls_back_in_both_directions` | no commit without health; U-Boot returns to X, and Y is disabled in both copies |
| the other three | geometry, refused paths and files, the read-only state after a failed write |

`tests/trial.rs` runs both sides together: the device on `FileStore` with the C code as its loader, its identity read from files, the messages through Unix socket pairs in the same process, and the controller with its ledger on disk.

| Tests | What they show |
|---|---|
| correct trial | A to B and B to A commit, and the controller learns of it before and after the reboot |
| substitution | a confirmation over a statement with any one byte changed is refused, by the device and by the controller; each item replaced in a correctly signed statement (slot, `seq`, reason, `boot_id`, FIT, tail and length of the SquashFS) is not confirmed; another device's statement or confirmation is refused |
| another pair | the same SquashFS under another FIT, or the reverse, is neither confirmed nor committed |
| restart | of the device, the updater and the controller: no earlier confirmation is accepted |
| expiry and replay | at the controller, at `accept` and at the commit; a confirmation expires 60 s after its statement was issued, not after its acceptance (query at t0, statement at t0 + 10 s, confirmation accepted 59.999 s after the statement: the commit is allowed at that instant and refused at exactly 60 s, and no file changes on the refusal); a second use of a statement, nonce or confirmation |
| network loss | no link, or a lost or cut statement or confirmation: the record files do not change and the device returns to the old slot; a link that comes back in time is enough |
| unclear commit | one new copy, with either slot running; both copies with the last reading or the answer lost; nothing written; an unreadable copy. `Committed` comes only with two identical copies, `Failed` only with a decided record |
| missing data | each `/chosen` property, `fit-sha256` of wrong size or zero, each line of the stage 1 file, another boot's or slot's file |
| failed builds | refused on the same and another device, after a restart of the controller, until `allow_retry`; a late fallback; a damaged, missing or locked ledger |
| latch | the marker alone commits nothing, a commit does not create it |

The stage 1 file in `tests/data/running-system` is compared with what the real `/init` writes by `tools/test-rootfs-binding.sh`, and parsed here, so the two sides cannot drift apart.

### Real U-Boot and stage 1 output

`tests/handover.rs` takes its boots from `tests/data/handover.txt` instead of making them up. `tools/build-identity.sh` writes that text file from one build: for each of 11 exported boots it takes the `/chosen` that the U-Boot sandbox handed to Linux, runs the real stage 1 `/init` on it with the SquashFS and manifest of the same build, and keeps the file `/init` wrote. It also checks that `/init` refuses another system under each `/chosen`, that the `Image` and the SquashFS are a pair, and that each `fit-sha256` is the SHA-256 of one of the FIT files, and that `/init` left a `running-system` for every boot.

| Scenario | Result |
|---|---|
| `trial-b`, commit, `normal-b` | confirmed once, committed; the records match the exports' `rec-a` and `rec-b` in `seq`, active slot, flags, `max_fail` and build ids; the second use of the statement, the confirmation and the proof is refused |
| `fallback-a`, after the commit | the build counts as failed and cannot be ordered again; A is adopted only with a recovery confirmation and an operator's approval |
| `trial-failed-a` (the trial reset) and `trial-load-failed-a` | failed, nothing written, the build cannot be ordered again, a new update can start |
| a confirmation made during the trial, used in `trial-failed-a`, `fallback-b` or `replaced-b` | not committed |
| the ordered build in B as a fallback (`fallback-b`, `fallback-b-after-failures`) | not confirmed, and not committed even if a faulty controller confirms it |
| the other FIT of the same kernel, a FIT hash with one bit changed, another SquashFS hash or length in the trial; the other FIT in the committed slot (`replaced-b`) | not confirmed, not committed, or reported as another build |
| stage 1 file of another boot or slot | no identity |
| `fit-sha256` missing (`manual-a`), any other property or the stage 1 file missing | no identity |

**This is one build, in the sandbox.** The file says `one-build yes` for a run only when the FIT's `kernel-1` and `fdt-1` are the pair's `Image` and DTB and the `/init` in that `Image` is the one in the repository. That holds for all ten boots with a FIT hash, and a test fails if it stops. The manual boot has no FIT hash, so nothing ties it to a build.

| Input | Origin |
|---|---|
| `Image` | real: kernel relinked from the commit in the build container, with the stage 1 of `5611c1d`. Only the initramfs is new; the other kernel objects come from the cached build of `f9d9bca` with the same `.config` |
| SquashFS, manifest, DTB | real, from the same run; byte for byte those of `f9d9bca`, because nothing in the root file system changed. Both slots use the one SquashFS, so only the FIT tells the builds apart |
| `a.itb`, `b.itb` | real `Image` and DTB, signed by `sign-fit.sh` with the production profile and a throwaway key. They differ only in the timestamp and the signature |
| `/chosen`, FIT hashes | real: the board's loader files in the U-Boot sandbox, built from a clean commit. It is not the device binary: the test harness, the modelled NAND and the sandbox's `bootm` are in it |
| `rec-a`, `rec-b` | made by `export-handover.sh`, read by U-Boot from the modelled `cache` volume. `bootctl` reaches the same fields on its own in the test |
| the state before each boot | set by the harness: the value of `NONRST_REG2` (a trial request, a trial that reset, three failures) and one flipped byte in the FIT of a slot that must not load. No boot follows from the previous one |
| end of `bootm` | real up to the jump: the kernel is loaded, the DTB is fixed up, `bootm` reports the jump and returns 0, and U-Boot exits with 0. The sandbox cannot run the kernel |
| stage 1 | the real `/init` in `bwrap`, with UBI, the mounts and the watchdog stubbed |
| `boot_id`, the boot that installs, health, keys, link | modelled |
| record backend | files, not UBI |
| one property changed or removed, another system in `/chosen` or the stage 1 file | modelled from real values |
| `both-failing`, `fallback-load-failed` | not exported; covered only with made-up input in `trial.rs` and the simulations |

#### Repeating it

```
tools/replay-handover-offline.sh kernel SEED REGISTRY WORK [CPU]
tools/replay-handover-offline.sh export CACHE WORK [CPU]
tools/replay-handover-offline.sh identity check WORK [CPU]
cargo test -p opendot-bootctl --test handover
```

`kernel` copies a finished `OPENDOT_OUT` (`SEED`) and a cargo registry, builds the agent and the root file system again and relinks the kernel from a clean clone of the commit. It then takes `/init` and the manifest out of the bytes of the finished `Image` itself and compares them with the repository and the SquashFS. `export` builds U-Boot and the sandbox from the same input cache as `docs/fit-signatures.md`, section 6.1, signs the two FITs, boots every row and checks it. `LOAD_SLOT_TEST=1` also runs `tools/test-load-slot.sh`, which shares `tools/load-slot-sandbox.sh` with the export. `identity check` compares the result with the committed file, `identity write` replaces it.

Both containers are named by ID, run without network, and are never pulled. The signing key lives on a tmpfs inside the container and goes with it. A new key gives new signatures, so **a second `export` gives other FIT hashes**: `identity check` compares the files of one `WORK`, not two runs. The `Image` and the sandbox's commit do repeat.

`build-identity.sh` itself needs `fdtget`, `cpio`, `zstd`, `busybox` and `bwrap`, only reads its inputs, and takes their paths from `PAIR`, `EXPORT`, `LINUX_FIT`, `RUNS` and `FIXTURE`. CI has none of the inputs, so it runs only the Rust side. After a change to stage 1, the loader or the kernel the file has to be made again by hand.

**The run behind the committed file** (2026-12-26, the release image of commit `bdc99fb0b4a435b1b7eb7233796c70132d77b0ec` with `OPENDOT_OTA=1`, no network). The step `kernel` was not needed: the kernel, device trees, system and stage 1 are the files of the clean image build itself. The container image with the pinned ID was not on this machine, so the image was built again and a local commit in the clone changed only its ID in the script:

| Artifact | SHA-256 |
|---|---|
| `cannoli-612-Image`, 11,382,792 B | `97ef5a95510ec0da6efd3317c4a5a289d3403db8e40b271a3d32a2a1dc4ab7e3` |
| `/init` in that `Image` | `9782d2794537b7ed3df29cf25f42e5466465132de80cd3e32593b382a659bb38` |
| `system-cannoli-base.sqfs` | `ab2b8876cf80308531831216f37c9a530db1889eb620a5854a79e577075b4955` |
| `mt8519-amazon-cannoli-ro.dtb` | `1737f7d832d74c4ae5b36549cf95d61a985962a1de8b81c4e3a7ce161d3ac117` |
| `a.itb` | `d983c9df7b5db0b26b859a95ceae628b0df2aba878a8b644ec008f89e28e03f9` |
| `b.itb` | `57c9ba680e30575c20859937486ad6a72aeee1813a631387a47ab56c1bc8c51f` |
| U-Boot sandbox, `2026.10-00001-gafec904011bf` | `766ffb553a1fe4ab5a4c4095055796e259e220b6eba04620871a372859f1e1c8` |
| `pair/SHA256SUMS` | `e4314f34a8f8366d17cd4807e9df95637fc33fd31a161ac143165440b0765607` |
| `export/SHA256SUMS` | `e223fb7c488e107ac7025b42c1b2bd2043d3de6b0cfad60d1ef6ace71794e3c7` |

- All 11 boots ended `bootm` properly and wrote nothing to the NAND; `export-handover.sh` stops on anything else. The `Image`, the system and the DTB are byte for byte those of the clean image build, listed in [pre-sealing-readiness.md](pre-sealing-readiness.md).
- `build-identity.sh` passed 22 of 22 checks, once when it wrote the file and once when it compared the file with the same inputs. `handover.rs` passed 12 of 12 tests with the new file. Only sizes, hashes and the records made of them changed against the file of 2026-12-23 (`1325189e`).

From the run of 2026-12-23, not repeated with the new file:

- `tools/test-load-slot.sh` in the same container: 191 passed, 0 failed, 4 skipped, because `OPENDOT_LINUX_FIT`, `OPENDOT_TRIO_INPUTS`, `OPENDOT_DEPLOYED_FIT` and `OPENDOT_RUNNING_SYSTEM` were not set.

Observations from the run of 2026-12-19, not repeated with the new file:

- An earlier run from another commit with the same sources gave the same `Image`, pair and sandbox binary. Both reuse the same seed, so this shows that the relink repeats, not that the kernel builds the same from nothing.
- Against the `Image` of `f9d9bca` (`fc4a038f...`), 76 bytes outside the initramfs differ, and 6 symbols moved, because the initramfs has another size.
- Negative control with the `Image`, a signed FIT and two handed-over DTBs of `f9d9bca`: none of its boots counts as one build with today's stage 1, and its own `/init` (`828ac403...`) boots the system but leaves no `running-system`, so `build-identity.sh` refuses it.
- Changing `one-build`, one digit of a FIT hash or the boot reason in the committed file by hand each made `handover.rs` fail.

#### What a new export must contain

`replay-handover-offline.sh` follows this list; it is also the contract for an export from another place, such as the device.

1. **Pair** (`PAIR`): `cannoli-612-Image`, `System.map`, `initramfs.cpio.zst`, `mt8519-amazon-cannoli-ro.dtb`, `system-cannoli-base.sqfs`, `system-cannoli-base.manifest`, all from one build of a clean commit that contains `5611c1d`, with slot policy `uboot`. If the root file system has not changed, relinking the kernel with the new initramfs is enough.
2. **FITs** (`EXPORT/*.itb`): `a.itb` and `b.itb` with that `Image` as `kernel-1` and that DTB as `fdt-1`, uncompressed, data inside the FIT. They may differ only in the signature's timestamp, but their SHA-256 must differ. Signed with a temporary key whose public half is in the sandbox's control DTB; the key is deleted after the run and never exported.
3. **Records**: `EXPORT/rec-a` (active A) and `EXPORT/rec-b` (the same after B is committed, `seq` one higher), at least the 64 bytes U-Boot read, both slots bootable, with the start of the SquashFS SHA-256 as build id of both slots.
4. **U-Boot**: built from a clean commit, so that `opendot,uboot` has no `-dirty`. The commit and the SHA-256 of the binary go beside the export.
5. **Boots** (`EXPORT/runs/NAME.dtb`): the raw DTB at the address Linux gets it, saved after the last fixup and without any extraction from a log, with the command and log of the run. Needed, as slot, reason, `seq` of `rec-a` = n:

| Boot | Slot, reason, `seq` |
|---|---|
| before the update | a, `normal`, n |
| trial | b, `trial`, n |
| after the commit | b, `normal`, n+1 |
| trial that reset | a, `trial-failed`, n |
| trial that did not load | a, `trial-load-failed`, n |
| late fallback | a, `fallback`, n+1 |
| the ordered build as a fallback | b, `fallback`, n |
| manual boot | any, without `fit-sha256` |

6. **Acceptance**: `RUNS="NAME ..." EXPORT=... PAIR=... LINUX_FIT=.../b.itb FIXTURE=NEW tools/build-identity.sh write` reports every boot with a FIT hash as one build. The constants at the top of `handover.rs` and its `seq` numbers then change with the file.

Even then it is the sandbox, not the device: the NAND, the real `bootm` and the kernel that reads this `/chosen` still need the USB test unit.

**Do the tests notice a defect?** Nineteen deliberate defects in `identity`, `confirm`, `control` and the checks of `Proof` were each caught by `trial.rs` or `txn.rs`: expiry, single use, nonces, separate contexts and each comparison left out in turn, and the ledger's refusal removed. For the record and the file backend, nine deliberate defects were tried in a copy, and each failed at least one test: U-Boot's C choosing the other copy on a tie, the write order reversed, only one copy written, readback and verification removed, commit without `Proof`, the read-only state forgotten, W1's write skipped, a reserved `seq` at the wrap, and the rest of the LEB filled with zeros. This was done by hand and is not part of the test run.

`tests/txn.rs` covers each refusal: wrong boot reason, repair of an unreadable copy and its refusal below the booted `seq`, trial boot, target = running, running ≠ committed, unreadable or divergent copies, each failed image check, a lease overtaken by another write, a trial of a slot that is not `BOOTABLE` or holds another build, health or a confirmation from another boot, slot, record or build, each failed health check, an approval from another boot, a record that contradicts the boot, a mismatched or missing build id, a key trial, a record changed since boot, the write order, a commit across the `seq` wrap that U-Boot then picks, and `recreate` only on readable invalid copies.

## Running the tests

```
cargo fmt --check -p opendot-bootctl
cargo clippy -p opendot-bootctl --all-targets -- -D warnings
cargo test -p opendot-bootctl
```

They need Rust (`File::try_lock` is in std since 1.89) and a C compiler; no device, no root, no network. The 147 tests took 1.5 minutes on one core at low priority; an earlier run of 141 of them took 6.5; the simulations sign and verify a confirmation for each commit, so the workspace optimises `curve25519-dalek` in the development profile too. The files live in Cargo's target directory.

`tests/supervisor.rs` compiles the real `opendot-watchdogd.c` with the host's C compiler and runs it as its usual two processes. `tests/supervisor/shim.c` replaces the clock, the sleep, the watchdog, the interface ioctls and `reboot` at link time, and the paths `/proc`, `/sys` and `/dev` lead to a directory in `/dev/shm`, which must be a tmpfs. The reports it writes go through `SupervisorReport::read_from` into the real `commit_trial` and `adopt_running`. Covered are the exact deadline, slow checks, failed keepalives, the grace and the tolerance, a router outage, a stuck, killed or blocked report writer, closed standard descriptors, a wrong or missing boot identity, and every refusal. It runs no kernel driver.

`sh tools/test-supervisor-arm64.sh` runs four outage cases and seven confirmation cases with the C supervisor and its syscall shim cross-compiled for ARM64 and executed by QEMU user mode. It needs the AArch64 GNU cross compiler and static libc, `qemu-aarch64` and `jq`. The Rust controller runs on the host. The shim simulates a refused restart and advances the clock across the hour boundary. It checks continued watchdog feeding, delayed retries and cancellation when connectivity returns. The confirmation cases cover a successful trial, a committed boot that ignores the marker, acceptance at 299.99 seconds and refusal at or after 300 seconds, including a check that straddles the deadline. The supervisor also rejects a symbolic link, an extra hard link, a nonempty file and a directory at the marker path. Each malformed marker leaves the trial unconfirmed until feeding stops at 300 seconds. A marker on disk before the tmpfs mount must leave the trial unconfirmed even after the mount. A fresh marker on tmpfs then confirms it. Separate tests replace either directory below PID 1’s root with a symlink to the original directory. Neither path can confirm the trial. These checks constrain file handling. A privileged process can still create a valid marker locally. No real restart or kernel shutdown handler runs.

Before the marker checks, a symbolic link to an empty file allowed the simulated commit and a marker on disk was latched at 15 seconds. In a separate Linux namespace test after `switch_root`, the previous supervisor failed only the symlink check. All 12 checks passed after the change. The updated supervisor passed all 25 host cases and three runs of the 11 ARM64 cases. A local Buildroot rebuild from `16c0222` plus this supervisor produced Image SHA-256 `f0e645fdfdbf69b6b2b8edfe7c7bb70459a7dc9a3bfcb2b8c8cb2c60766e9427`. The extracted stage 1 watchdog matched the static program in the build tree byte for byte. Repeating the build reproduced the Image, device tree, system and manifest. This image has not booted on a physical Echo.

The 20 December 2026 lab run reproduced repeated sync and restart requests five seconds apart with the previous supervisor. The revised supervisor passed all 23 host cases and the four ARM64 outage cases. The rebuilt default kernel (SHA-256 `02d752f96421e917c5472034f0c0db4b5e7f68d13b5086f60295e918fe0adb57`) had `open_timeout=120`, `handle_boot_enabled=1`, `nowayout=1` and `stop_on_reboot=-1` at the corresponding System.map offsets. That last value leaves the driver policy in effect. The MTK driver requests stop on reboot. This image has no protection demonstrated against a stall after the restart notifier stops the hardware timer.

`tests/live.rs` uses the same board with the real socket and puts checks of the supervisor between the reads of a slow store and into the wait for the answer, for all three operations: a healthy report at 100 s with a dead writer and a failed keepalive at 105 s, reads of 20 s to 300 s, time that only one clock counts, a supervisor that dies before or after the question, old, cut and changed answers, and a flood of questions that must neither feed a sick board nor hold up a healthy one. Each refusal must leave the store as it was.

`tests/bound.rs` covers the 900 s deadline with the real supervisor, the real commit code and the U-Boot decision in C. With a check every 5 s up to 8000 s of simulated time, a confirmed trial without a signature, with one failed keepalive, with a dead writer or without an access point is fed last at 895 s, and U-Boot returns to the old slot. It also covers the exact limits, boots without the deadline, a lost and a late message, an outage after the commit, and an updater that dies before, in, between and after the two copies, with and without a restart in the same boot: one of the two systems always boots, and never a second trial. In a simulated delay, a commit admitted by the check at 840 s runs through the real `commit_trial`, and its write is paused before the first or before the second copy until 895 s or until 900 s. Both copies are new in all four cases. Paused until 895 s, the message is taken by the check at 900 s, which handles it before it compares the clock, and the trial is fed on. Paused until 900 s, that check has already run, the message comes after it, `settled` is `NotSettled`, a later `settle_trial` gives the same answer and the last feeding was at 895 s. In both cases a simulated crash is followed by a boot of slot B with reason `Normal` and fail count 1. The simulation has no hardware watchdog reset: the supervisor only stops feeding, and each copy is whole old or whole new. Power cuts around these writes are the cases above.

`tests/faults.rs` makes calls of the supervisor fail: `open` of `/dev/null`, `dup2`, `fork`, `pipe`, `fcntl`, `fdopen`, both timeout ioctls, a short read of the boot identity, a process without free descriptors (a real `RLIMIT_NOFILE`) and a report that no longer fits its tmpfs (a short write, then `ENOSPC`). The watchdog must still be fed by the same rules, no descriptor may leak, and nothing may commit on the old report.

## Simulation is not a power-cut test

Issue #21 asks for "200 power cuts during commit with zero unbootable outcomes". **None of the 200 has been done, and no number above counts towards them.** The thousands of runs here and the 200 cuts answer different questions:

| | Simulation (here) | 200 real cuts (#21) |
|---|---|---|
| Question | is the order of steps right, *if* one LEB change is atomic | *is* it atomic on this NAND, driver and UBI, and does the Echo boot |
| A cut | an error returned at a chosen store operation, or a file cut at a chosen byte | supply voltage falling at a random moment of a NAND program or erase |
| NAND | none: no bit flips, ECC, half-programmed or half-erased pages, disturbed neighbours | the real MT8519 SPI NAND |
| UBI | not run: rename stands in for it | Linux writes, then U-Boot's own UBI attaches what is left |
| U-Boot | the real decision and parser code, compiled for the host | the whole U-Boot: attach, reading the record, loading and starting a slot |
| Register | a variable | `NONRST_REG2`, as the hardware leaves it |
| Coverage | every step, both directions, repeatable | random moments, 200 samples |

`rename` and `fsync` on the host are no evidence for `UBI_IOCEBCH`: they only give the simulation the same contract. Zero failures in 200 independent cuts would itself only bound the failure rate at about 1.5 % (95 % confidence). The simulation finds wrong logic, which 200 random cuts may miss; the cuts find wrong assumptions, which no simulation can.

The simulator assumes what Design A assumes and has not been measured here:
- `UBI_IOCEBCH` is atomic on this NAND and driver: after a cut, the LEB holds the old or the new 4096 bytes. The simulator also tears writes at arbitrary bytes, so a torn copy is shown to be caught by the CRC and the other copy, but not that UBI never returns a third state (for example a LEB that reads as erased or with an I/O error after attach).
- A read that succeeds returns what NAND holds, apart from the injected faults.
- U-Boot reads only the first 64 bytes of each LEB, and an error reads as an invalid copy.
- `NONRST_REG2` is cleared by a power cut and kept by a crash (section 5.4, `[P]` for the register; the simulator only follows that).

Confirmation requires real power cuts while Linux runs `UBI_IOCEBCH` on a recoverable bench. This campaign is on hold with [USB disconnected](recovery-limits.md#current-bench-access).

## Open dependencies

- **Real backend:** implemented in `bootctl-ubi` as described here and tested on synthetic NAND in QEMU, also behind the kernel's [write guard](buildroot.md#writes-to-nand) ([ota-device.md](ota-device.md)), but not yet on a real NAND. The requirement was a `RecordStore` on `/dev/ubi0_N` for `cache` (`UBI_IOCEBCH` with `{lnum, 4096, dtype}`, one 4096-byte `write()`, readback by `read()`; never `bytes` 0, which is not atomic in UBI; a read-only UBI after a write error reported as `IoError::ReadOnly`) and its own review. The installed device tree attaches `ubi0` read-write; the guard then lets `cache` and the inactive slot be written. The claim of `cache` (Q3) is an exclusive open of the volume, held for the whole transaction.
- **FIT identity from U-Boot:** `opendot,fit-sha256` (section 5.6) is merged and tested on one build in the sandbox. Still missing are its deployment on a device and FIT signatures (PR #24) so that it means more than "this is what was in the volume". Without it no commit is possible.
- **Evidence of the installed pair:** solved by the signed approval list, which holds the hashes and lengths of both files of a build; `approve-package.sh` checks the binding before it signs. `ImageEvidence.fit_system` is the system manifest in the initramfs of the FIT that was written. `check-binding.sh` extracts it at build time; the updater needs its own way, or a signed release manifest that lists FIT hash, length and SquashFS hash.
- **Keys:** where the device key and the controller's public key live, how a device is enrolled, and how either key is replaced. The [observation key](#provisioning-an-observation-key-for-one-session) covers read-only reporting. Persistent enrolment on the device and rotation are in [ota-keys.md](ota-keys.md); no Echo is enrolled yet.
- **Transport and callers:** `ota/` runs `Controller` for simulated devices and takes requests from Home Assistant, with `allow_retry` and `abandon` for the operator ([ota-home-assistant.md](ota-home-assistant.md)). The simulator there runs `Confirmer` and commits with the live consent of the real `opendot-watchdogd.c` through `SupervisorSocket` under a test name, in simulated time. The TCP exchange runs in the lab only. `opendot-ota-control` runs these parts for a real device ([ota-device.md](ota-device.md)), so far only in QEMU. Where the controller finally runs is [proposed](ota-controller-placement.md), not decided. The caller is trusted to supply truthful local health readings and operator approval. The report is a file: every daemon runs as root, so an image under trial could forge it, like `R`; only the signed confirmation comes from outside. `confirm_recovery` still needs an operator's interface. The remote side also sets `R` (section 5.5) separately.
- **Records without build ids:** the records written by the flasher on the test unit carry no build ids that match an image, so `commit_trial` and `adopt_running` refuse on them; the first Linux-written records come from `recreate` or a flasher record with build ids. `opendot-ota-controller first-record` makes such a record for [the first image](ota-device.md#the-first-image).
- **A copy U-Boot reads but Linux cannot:** when the newest copy (the one U-Boot booted with) keeps failing to read in Linux, `repair` refuses on every boot (`RecordOlderThanBoot`), so nothing is written and no update can start until that copy reads again. Safe, but there is no automatic way forward; it needs the real backend's error handling and a report to Home Assistant.
- **Locking:** one writer only. `FileStore` holds a lock for its lifetime, the real backend an exclusive open of `cache`.
- **Not covered:** `OD_STATE` and `FAIL_COUNT` writes (kernel `reboot-mode-opendot` and `opendot-bootstate`), the image writer, signatures.
