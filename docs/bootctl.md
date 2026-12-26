# `bootctl`: the Linux side of the slot record (offline)

`bootctl/` is a Rust library (`opendot-bootctl`) that decides and serializes every change Linux makes to the Design A slot record in `cache` (`docs/mainline-uboot.md` sections 5.3 to 5.7). It is the step "Linux cannot commit a record" of section 3.16.

**Scope of this stage.** Decision logic, the record codec and an in-memory store only. There is no backend for UBI, MTD or block devices, no `UBI_IOCEBCH`, no updater, nothing that writes an image, and the agent does not link it. Nothing here has run on an Echo. Every result below is a host simulation, not a power-cut test (see [Simulation is not a power-cut test](#simulation-is-not-a-power-cut-test)).

## Modules

| Module | What it does |
|---|---|
| `record` | The 64-byte record of section 5.3, padded with `0xFF` to 4096 bytes at the start of each LEB. `parse` applies U-Boot's checks in U-Boot's order; `encode` refuses any record U-Boot would reject, and also unknown flag bits |
| `seq` | `is_newer` (`(int32)(a − b) > 0`), `next` (1 after `0xFFFFFFFE`, never 0 or `0xFFFFFFFF`), `select` (U-Boot's choice of copy: newest valid, LEB 0 on a tie) |
| `snapshot` | Both copies as read: valid (record and raw LEB), invalid (why) or unreadable. A read error counts as invalid for U-Boot's choice, as `od_read_record()` does; it blocks every Linux write except `repair` |
| `chosen` | `/chosen` from OpenDot U-Boot (section 5.6) parsed from property bytes: slot, boot reason, trial, fail count, record `seq`. Absent `opendot,slot` means the stock loader; malformed or inconsistent properties are errors, never defaults |
| `uboot` | A Rust model of `od_decide()` and `od_load_failed()`, used by the simulator. It is checked against the real C on every run of the tests (below) |
| `txn` | The record transactions, with their preconditions |
| `store`, `mem` | The `RecordStore` trait (`read(lnum)`, `change(lnum, 4096 bytes)`) and `MemStore`, an in-memory store with fault injection |

## Transactions

Before granting or using a lease, Linux requires a valid boot sequence and a record at that sequence or demonstrably newer. A difference of exactly half the sequence space has no defined ordering and blocks repair and updates. Unknown flag bits block logical changes, even when clearing a slot would otherwise discard them.

Every write goes through one routine: the new record is written to the older or invalid copy first (LEB 1 when both are equal), read back and compared byte for byte, then the other copy the same way, and finally both copies are read again and must be identical and equal to what was written. Any error stops at once; the result is reported as uncertain, and the caller reads the record again and repairs before anything else. The untouched copy still holds the previous record, so the newest valid record is always the old or the new one.

All writing transactions except `repair` refuse (`Refusal`, nothing written) when a copy cannot be read, when no copy is valid, or when the two copies differ.

| Transaction | When | Writes |
|---|---|---|
| `repair(record-seq)` | every boot, first | the newest valid copy, raw and `seq` unchanged, over the stale, invalid or unreadable one (`UBI_IOCEBCH` maps a fresh PEB, so it also cures a LEB that no longer reads). Equal `seq` with different content counts as stale on LEB 1, because U-Boot reads LEB 0 then. Refuses when the newest valid copy is older than the `seq` U-Boot booted with: a newer copy that now reads as invalid must not be overwritten by an older record |
| `begin_update(target)` (W1) | committed boot (`trial` 0, reason `normal`, `trial-failed` or `trial-load-failed`), running slot = record's active slot, target = the other slot | `seq + 1`, target `BOOTABLE` cleared and its build id zeroed. Returns an `InactiveSlotLease`, the only way to reach `mark_installed`. If the target is already not `BOOTABLE`, the lease comes without a write |
| `mark_installed(lease, evidence)` | same boot conditions; record `seq` still the lease's, target still not `BOOTABLE` | `seq + 1`, target `BOOTABLE`, its build id = first 8 bytes of the rootfs SHA-256. `ImageEvidence` must show FIT readback = manifest, rootfs readback = manifest, and the rootfs id the FIT declares = the rootfs build id |
| `commit_trial` | `trial` 1 with reason `trial` (a Vol+ `key` trial never commits); record `seq` = `/chosen` `record-seq`; running slot `BOOTABLE` and not active; its recorded build id = the running build; a `Confirmation` carrying this boot's `boot_id` | `seq + 1`, active = running, both slots `BOOTABLE`, `FALLBACK_ALLOWED` kept |
| `adopt_running` | after `fallback` or `both-failing`, running ≠ active, with an `OperatorApproval` and a `Confirmation` from this boot, running build = recorded build | `seq + 1`, active = running, the failing slot's `BOOTABLE` cleared, so the next `begin_update` may target it |
| `recreate` | both copies readable and invalid, reason `no-record`, running slot A, confirmed | `seq` 1, active A, only A `BOOTABLE` (E5) |

**Running versus committed slot.** `/chosen` carries only the running slot; the committed slot is the record's `active_slot`. `BootView` reports both. They differ in three cases, and `begin_update` refuses in all of them:
- after a fallback: the "inactive" slot is then the committed one, and both readings of "inactive" are wrong (the running slot, or a slot W1 cannot clear while it is active). `adopt_running` is the explicit way out, as section 5.5 requires an operator for it;
- in a trial, before the commit;
- when U-Boot booted an older record than Linux then reads (the simulator reaches it: a commit interrupted after its first copy, and U-Boot failing to read that copy at the next boot). The record is newer than `/chosen` `record-seq`; `repair` makes both copies say so, and an orderly reboot boots the committed slot.

**Boots that need a reboot before an update.** `begin_update` accepts only `normal`, `trial-failed` and `trial-load-failed`. After `both-failing`, `fallback-load-failed` or `manual` on the committed slot, and right after `recreate` (`no-record`), an orderly reboot (`C0`, fail count 0) gives a `normal` boot first.

**`Confirmation` and `OperatorApproval` are only as good as their caller.** They are plain values with a public `boot_id`, compared with the `boot_id` the caller also passes in; nothing in this crate proves that the supervisor latched `R` or that an operator approved. They make the precondition explicit in every signature and reject a stale value from another boot, nothing more. Tying them to the real source is an open dependency (below). The 300 s deadline is the supervisor's (it stops feeding), not the commit's: once `R` is latched the deadline is gone (section 5.5).

**After a failed trial** the updater calls `begin_update` again, which clears the failed slot's `BOOTABLE`, so a later fallback cannot land on an image that failed its trial (WallView holds a failed version for the same reason).

## Interoperability with U-Boot

The C test driver is licensed under GPL-2.0-or-later, like the rest of the crate. Each test process builds its own executable once and shares it across the parallel tests. `tests/c_oracle.rs` compiles `bootloader/u-boot/src/board/opendot/cannoli/opendot_ab.c` unchanged with the host `cc` (`-Wall -Wextra -Werror`, or `$CC`), together with `tests/oracle/driver.c`, and feeds the same synthetic vectors to C and Rust. All must agree, line by line:

| Vectors | Count |
|---|---|
| CRC-32 over 0–199, 4095 and 4096 bytes | 202 |
| record parse: the C test's golden record, short buffers, erased and zeroed LEBs, every single-bit flip, every value of bytes 4–7 and 12–15 with a fixed CRC, `seq` edges, 20,000 random valid-CRC records, 2,000 random buffers | 24,575 |
| records encoded by Rust (`seq` 1, `0x80000000`, `0xFFFFFFFE`, random) parsed by C | 5,000 |
| copy choice: validity × `seq` edges around 0, `0x7FFFFFFF`/`0x80000000` and the wrap, `next(seq)` both ways, 50,000 random pairs | 50,420 |
| `od_decide()` and three `od_load_failed()` calls: 23 `OD_STATE` values × fail count 0–15 × key × 217 records (invalid, and active 0–2 × flags 0–7 × `max_fail` 0–8), foreign register bits, every 97th at EL3; and every `OD_STATE` 0–255 × fail count × key × active slot | 264,144 |
| reason names | 12 |

For every U-Boot decision that boots, the `/chosen` properties it would write are parsed by `chosen::BootInfo` and must come back unchanged, so no decision of the C code is rejected by Linux. A one-character mutation of the Rust model (`fc >= max_fail` to `>`) fails the decision test.

## Simulated interruptions

`tests/sim.rs` runs a whole update on a simulated device (two record LEBs in `MemStore`, `NONRST_REG2`, the two slots' images) with the `uboot` model as the loader: repair, W1, writing the inactive slot, `mark_installed`, `reboot try-Y`, the trial with its confirmation, `commit_trial`, an orderly reboot. At every boot it asserts that a valid copy exists, that a slot with a partial image is never `BOOTABLE` in any valid copy (W1), that every `BOOTABLE` slot holds the build the record names, that U-Boot never chooses a fallback into a partial slot, and that U-Boot never stops. The simulated updater resumes from what the record says; when the running slot is not the committed one outside a trial, it checks that `begin_update` refuses and reboots.

The fault set, each injected at one store operation: a power cut before a change, after it, or torn after 0, 1, 4, 8, 12, 13, 14, 16, 40, 60, 62, 64, 2048 or 4096 bytes; a failed write that did or did not land; a write that lands corrupt in the record or in the padding; a failed, corrupt or short read (also during readback). A write fault that falls on a read, or a read fault on a change, has no effect; the tables count those runs separately.

| Test | What is injected | Runs |
|---|---|---|
| `every_fault_at_every_store_operation_of_an_update` | every fault at each store operation of a clean update (plus two after it), for start `seq` 1, `0x7FFFFFFF`, `0xFFFFFFFC`–`0xFFFFFFFE` and either active slot. Each interrupted run is recovered six ways: after a power-on reset (`NONRST_REG2` cleared) or a crash (register kept), each with U-Boot reading both copies or failing to read copy 0 or copy 1 (skipped when the other copy is not valid, two faults at once); then the update is resumed to the end | 8,840 (the fault took effect in 6,300; 4,800 interrupted; 18,360 recovery boots with a U-Boot read error; 500 boots where U-Boot booted an older record than Linux then read) |
| `any_fault_during_recovery_from_a_power_cut` | after a first cut (torn at 13 bytes, or after the change) at each operation, every fault of the set at each operation of the recovery | 53,248 (43,008 effective) |
| `interrupted_adopt_running_leaves_old_or_new` | every fault at each operation of `adopt_running` in a fallback boot, then a power cut | the record is the old one (A, `seq` 20) or the new one (B, A not `BOOTABLE`); `repair` makes the copies equal |
| `interrupted_recreate_leaves_no_record_or_the_new_one` | every fault at each operation of `recreate` | no valid copy (retried) or the new `seq` 1; slot A boots with `seq` 1 |
| `power_cut_while_writing_the_inactive_slot` | cut with a partial image | X boots, Y not `BOOTABLE` |
| `committed_slot_crashing_while_inactive_slot_is_partial_never_falls_back` | 20 crashes of X, then `reboot try-Y` onto the partial image | always X; fail count saturates at 15; the trial falls back in the same boot (`trial-load-failed`) |
| `unhealthy_new_image_rolls_back_and_is_disarmed` | a trial that is never confirmed | X, `trial-failed`, Y no longer `BOOTABLE` |
| `crash_after_commit_before_reboot_boots_the_new_slot` | crash right after a commit in the trial boot (`OD_STATE` still `Y3`) | Y boots normally, fail count 1 |
| corrupt or stale copies at rest | bit flips, an older copy across the wrap | U-Boot uses the other copy; `repair` restores it without changing the record |

`tests/txn.rs` covers each refusal: wrong boot reason, repair of an unreadable copy and its refusal below the booted `seq`, trial boot, target = running, running ≠ committed, unreadable or divergent copies, each failed image check, a lease overtaken by another write, a confirmation or approval from another boot, a mismatched or missing build id, a key trial, a record changed since boot, the write order, a commit across the `seq` wrap that U-Boot then picks, and `recreate` only on readable invalid copies.

## Simulation is not a power-cut test

The simulator assumes what Design A assumes and has not been measured here:
- `UBI_IOCEBCH` is atomic on this NAND and driver: after a cut, the LEB holds the old or the new 4096 bytes. The simulator also tears writes at arbitrary bytes, so a torn copy is shown to be caught by the CRC and the other copy, but not that UBI never returns a third state (for example a LEB that reads as erased or with an I/O error after attach).
- A read that succeeds returns what NAND holds, apart from the injected faults.
- U-Boot reads only the first 64 bytes of each LEB, and an error reads as an invalid copy.
- `NONRST_REG2` is cleared by a power cut and kept by a crash (section 5.4, `[P]` for the register; the simulator only follows that).

Only cuts of real power on the USB test unit while Linux runs `UBI_IOCEBCH` can confirm these (the roadmap's "200 power cuts during commit with zero unbootable outcomes"). None has been done.

## Open dependencies

- **Real backend:** a `RecordStore` on `/dev/ubi0_N` for `cache` (`UBI_IOCEBCH` with `{lnum, 4096, dtype}`, one 4096-byte `write()`, readback by `read()`), its own review, and `cache` attached read-write, which today's read-only UBI (`docs/buildroot.md`) does not allow. The claim of `cache` (Q3) is still open.
- **Rootfs id in the FIT:** `ImageEvidence.fit_rootfs_id` assumes the FIT declares the SHA-256 (or its first 8 bytes) of the SquashFS it boots, signed with the configuration (PR #24). The image build does not do this yet; without it, "FIT and rootfs match" is checked against the manifest only.
- **Running build id:** `commit_trial` and `adopt_running` need the running system's build id, from a hash of `system_Y` or a `/chosen` property; neither exists.
- **Confirmation and approval source:** `Confirmation` stands for the supervisor's latched `R` (section 5.5, PR #22, `/run/opendot/reachable` read only by `opendot-watchdogd`), `OperatorApproval` for an operator action. Today any caller can build either. How `R` reaches the updater (and the real `boot_id` with it), whether a Home Assistant session may confirm, and where an approval comes from need their own design; until then these types should not be constructible outside that source.
- **Records without build ids:** the records written by the flasher on the test unit carry no build ids that match an image, so `commit_trial` and `adopt_running` refuse on them; the first Linux-written records come from `recreate` or a flasher record with build ids.
- **A copy U-Boot reads but Linux cannot:** when the newest copy (the one U-Boot booted with) keeps failing to read in Linux, `repair` refuses on every boot (`RecordOlderThanBoot`), so nothing is written and no update can start until that copy reads again. Safe, but there is no automatic way forward; it needs the real backend's error handling and a report to Home Assistant.
- **Locking:** one writer only. WallView's `wallview-state` holds a `flock` for every write; the backend and the updater need the same.
- **Not covered:** `OD_STATE` and `FAIL_COUNT` writes (kernel `reboot-mode-opendot` and `opendot-bootstate`), the image writer, signatures, the trigger from Home Assistant.
