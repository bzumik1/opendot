# `bootctl`: the Linux side of the slot record (offline)

`bootctl/` is a Rust library (`opendot-bootctl`) that decides and serializes every change Linux makes to the Design A slot record in `cache` (`docs/mainline-uboot.md` sections 5.3 to 5.7). It is the step "Linux cannot commit a record" of section 3.16.

**Scope of this stage.** Decision logic, the record codec, and two stores for the host: one in memory, one in regular files. There is no backend for UBI, MTD or block devices, no `UBI_IOCEBCH`, no updater, nothing that writes an image, and the agent does not link it. Nothing here has run on an Echo. Every result below is a host simulation, not a power-cut test (see [Simulation is not a power-cut test](#simulation-is-not-a-power-cut-test)).

## Modules

| Module | What it does |
|---|---|
| `record` | The 64-byte record of section 5.3, padded with `0xFF` to the 4096-byte LEB. `parse` applies U-Boot's checks in U-Boot's order; `encode` refuses any record U-Boot would reject, and also unknown flag bits |
| `seq` | `is_newer` (`(int32)(a − b) > 0`), `next` (1 after `0xFFFFFFFE`, never 0 or `0xFFFFFFFF`), `select` (U-Boot's choice of copy: newest valid, LEB 0 on a tie) |
| `snapshot` | Both copies as read: valid (record and raw LEB), invalid (why) or unreadable. A read error counts as invalid for U-Boot's choice, as `od_read_record()` does; it blocks every Linux write except `repair` |
| `chosen` | `/chosen` from OpenDot U-Boot (section 5.6) parsed from property bytes: slot, boot reason, trial, fail count, record `seq`. Absent `opendot,slot` means the stock loader; malformed or inconsistent properties are errors, never defaults |
| `uboot` | A Rust model of `od_decide()` and `od_load_failed()`, used by the simulator. It is checked against the real C on every run of the tests, and again at every simulated restart (below) |
| `txn` | The record transactions, with their preconditions |
| `store`, `mem` | The `RecordStore` trait (`read(lnum)`, `change(lnum, 4096 bytes)`), whose `change` stands for one atomic LEB change, and `MemStore`, an in-memory store with fault injection |
| `file` | `FileStore`, the same trait over a directory of regular files with the geometry of `cache` (see [The file backend](#the-file-backend)) |

## Transactions

Every write goes through one routine: the new record is written to the older or invalid copy first (LEB 1 when both are equal), read back and compared byte for byte, then the other copy the same way, and finally both copies are read again and must be identical and equal to what was written. Any error stops at once; the result is reported as uncertain, and the caller reads the record again and repairs before anything else. The untouched copy still holds the previous record, so the newest valid record is always the old or the new one.

All writing transactions except `repair` refuse (`Refusal`, nothing written) when a copy cannot be read, when no copy is valid, or when the two copies differ.

| Transaction | When | Writes |
|---|---|---|
| `repair(boot)` | every boot, first | the newest valid copy, raw and `seq` unchanged, over the stale, invalid or unreadable one (`UBI_IOCEBCH` maps a fresh PEB, so it also cures a LEB that no longer reads). Equal `seq` with different content counts as stale on LEB 1, because U-Boot reads LEB 0 then. Refuses when the newest valid copy is older than the `seq` U-Boot booted with (`RecordOlderThanBoot`): a newer copy that now reads as invalid must not be overwritten by an older record. Refuses too when the `seq` is the booted one, the boot reason says the committed slot runs, and the record names the other slot (`RecordContradictsBoot`) |
| `begin_update(target)` (W1) | committed boot (`trial` 0, reason `normal`, `trial-failed` or `trial-load-failed`), running slot = record's active slot, target = the other slot | `seq + 1`, target `BOOTABLE` cleared and its build id zeroed. Returns an `InactiveSlotLease`, the only way to reach `mark_installed`. If the target is already not `BOOTABLE`, the lease comes without a write |
| `mark_installed(lease, evidence)` | same boot conditions; record `seq` still the lease's, target still not `BOOTABLE` | `seq + 1`, target `BOOTABLE`, its build id = first 8 bytes of the rootfs SHA-256. `ImageEvidence` must show FIT readback = manifest, rootfs readback = manifest, and the rootfs id the FIT declares = the rootfs build id |
| `authorize_trial(target, build)` | same boot conditions; both copies read again, valid and identical; target `BOOTABLE` with exactly this build id | nothing. Returns a `TrialRequest` (slot, `seq`, build id, the reboot argument `try-a` or `try-b`), which cannot be built any other way |
| `commit_trial` | `trial` 1 with reason `trial` (a Vol+ `key` trial never commits); record `seq` = `/chosen` `record-seq`; running slot `BOOTABLE` and not active; its recorded build id = the running build; a `Proof` for this trial (below) | `seq + 1`, active = running, both slots `BOOTABLE`, `FALLBACK_ALLOWED` kept |
| `adopt_running` | after `fallback` or `both-failing`, running ≠ active, with an `OperatorApproval` and a `Proof` for this boot, running build = recorded build | `seq + 1`, active = running, the failing slot's `BOOTABLE` cleared, so the next `begin_update` may target it |
| `recreate` | both copies readable and invalid, reason `no-record`, running slot A, with a `Proof` | `seq` 1, active A, only A `BOOTABLE` (E5) |

**Running versus committed slot.** `/chosen` carries only the running slot; the committed slot is the record's `active_slot`. `BootView` reports both. They differ in three cases, and `begin_update` refuses in all of them:
- after a fallback: the "inactive" slot is then the committed one, and both readings of "inactive" are wrong (the running slot, or a slot W1 cannot clear while it is active). `adopt_running` is the explicit way out, as section 5.5 requires an operator for it;
- in a trial, before the commit;
- when U-Boot booted an older record than Linux then reads (the simulator reaches it: a commit interrupted after its first copy, and U-Boot failing to read that copy at the next boot). The record is newer than `/chosen` `record-seq`; `repair` makes both copies say so, and an orderly reboot boots the committed slot.

**Boots that need a reboot before an update.** `begin_update` accepts only `normal`, `trial-failed` and `trial-load-failed`. After `both-failing`, `fallback-load-failed` or `manual` on the committed slot, and right after `recreate` (`no-record`), an orderly reboot (`C0`, fail count 0) gives a `normal` boot first.

**Why `authorize_trial` exists.** U-Boot boots a requested trial slot without looking at its `BOOTABLE` flag, so a `reboot try-Y` after W1 would start a partial image. Only Linux can prevent that: the updater reboots into a trial only with a `TrialRequest`. A plain `reboot try-Y` by hand bypasses this.

**`Proof`: health and remote reach of the right trial.** `commit_trial`, `adopt_running` and `recreate` take a `Proof` of two parts, and refuse when either is missing, failed or about another system:
- `LocalHealth`: this boot's `boot_id`, and boot completed, network, sshd and agent all up (`HealthFromAnotherBoot`, `Unhealthy`);
- `RemoteConfirmation`: what the remote side says it reached, a `BootIdentity` of `boot_id`, slot, record `seq` and build id. `boot_id` must match (`ConfirmationFromAnotherBoot`) and so must the rest (`ConfirmationForAnotherSystem`), so a confirmation of the old system, or of an earlier trial, cannot commit this one.

**`Proof` and `OperatorApproval` are only as good as their caller.** They are plain values; nothing in this crate proves that the supervisor latched `R`, that the health checks ran or that an operator approved. They make the precondition explicit in every signature and reject a value from another boot, slot, record or build, nothing more. Tying them to the real source is an open dependency (below). The 300 s deadline is the supervisor's (it stops feeding), not the commit's: once `R` is latched the deadline is gone (section 5.5).

**After a failed trial** the updater calls `begin_update` again, which clears the failed slot's `BOOTABLE`, so a later fallback cannot land on an image that failed its trial (WallView holds a failed version for the same reason).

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
| `committed_slot_crashing_while_inactive_slot_is_partial_never_falls_back` | 20 crashes of X, then `reboot try-Y` onto the partial image | always X; fail count saturates at 15; the trial falls back in the same boot (`trial-load-failed`) |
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

**Do the tests notice a defect?** Nine deliberate defects were tried in a copy, and each failed at least one test: U-Boot's C choosing the other copy on a tie, the write order reversed, only one copy written, readback and verification removed, commit without `Proof`, the read-only state forgotten, W1's write skipped, a reserved `seq` at the wrap, and the rest of the LEB filled with zeros. This was done by hand and is not part of the test run.

`tests/txn.rs` covers each refusal: wrong boot reason, repair of an unreadable copy and its refusal below the booted `seq`, trial boot, target = running, running ≠ committed, unreadable or divergent copies, each failed image check, a lease overtaken by another write, a trial of a slot that is not `BOOTABLE` or holds another build, health or a confirmation from another boot, slot, record or build, each failed health check, an approval from another boot, a record that contradicts the boot, a mismatched or missing build id, a key trial, a record changed since boot, the write order, a commit across the `seq` wrap that U-Boot then picks, and `recreate` only on readable invalid copies.

## Running the tests

```
cargo fmt --check -p opendot-bootctl
cargo clippy -p opendot-bootctl --all-targets -- -D warnings
cargo test -p opendot-bootctl
```

They need Rust (`File::try_lock` is in std since 1.89) and a C compiler; no device, no root, no network. The 54 tests take about 100 s on one core. The files live in Cargo's target directory.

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

Only cuts of real power on the USB test unit while Linux runs `UBI_IOCEBCH` can confirm these.

## Open dependencies

- **Real backend:** a `RecordStore` on `/dev/ubi0_N` for `cache` (`UBI_IOCEBCH` with `{lnum, 4096, dtype}`, one 4096-byte `write()`, readback by `read()`; never `bytes` 0, which is not atomic in UBI; a read-only UBI after a write error reported as `IoError::ReadOnly`), its own review, and `cache` attached read-write, which today's read-only UBI (`docs/buildroot.md`) does not allow. The claim of `cache` (Q3) is still open.
- **Rootfs id in the FIT:** `ImageEvidence.fit_rootfs_id` assumes the FIT declares the SHA-256 (or its first 8 bytes) of the SquashFS it boots, signed with the configuration (PR #24). The image build does not do this yet; without it, "FIT and rootfs match" is checked against the manifest only.
- **Running build id:** `commit_trial` and `adopt_running` need the running system's build id, from a hash of `system_Y` or a `/chosen` property; neither exists.
- **Proof and approval source:** `RemoteConfirmation` stands for the supervisor's latched `R` (section 5.5, PR #22, `/run/opendot/reachable` read only by `opendot-watchdogd`), `LocalHealth` for the supervisor's checks, `OperatorApproval` for an operator action. Today any caller can build them. `R` is an empty marker without an identity, so the remote side must also pass on the `boot_id`, slot, record `seq` and build id it saw. How that reaches the updater, whether a Home Assistant session may confirm, and where an approval comes from need their own design; until then these types should not be constructible outside that source.
- **A failed version:** nothing here remembers that a build failed its trial; after the rollback the updater must not offer the same build again by itself.
- **Records without build ids:** the records written by the flasher on the test unit carry no build ids that match an image, so `commit_trial` and `adopt_running` refuse on them; the first Linux-written records come from `recreate` or a flasher record with build ids.
- **A copy U-Boot reads but Linux cannot:** when the newest copy (the one U-Boot booted with) keeps failing to read in Linux, `repair` refuses on every boot (`RecordOlderThanBoot`), so nothing is written and no update can start until that copy reads again. Safe, but there is no automatic way forward; it needs the real backend's error handling and a report to Home Assistant.
- **Locking:** one writer only. `FileStore` holds a lock for its lifetime; the real backend and the updater need the same (WallView's `wallview-state` holds a `flock` for every write).
- **Not covered:** `OD_STATE` and `FAIL_COUNT` writes (kernel `reboot-mode-opendot` and `opendot-bootstate`), the image writer, signatures, the trigger from Home Assistant.
