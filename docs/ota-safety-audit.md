# OTA and NAND safety audit for Integration 2/2

Audit of 22 December 2026 for the merge into `t3-hp/integrated-v1-complete` and for the one USB flash after which the port is sealed. It covers code, commits and saved logs. No Echo, kernel build or QEMU run was part of it.

| Branch | Audited commit |
|---|---|
| `t3-hp/integrated-v1-candidate` ("cand") | `93f06e8` |
| `t3-hp/ota-ubi-ebch-hardening` ("ebch") | `c4b75db` |
| `t3-hp/writable-data-partition` ("data") | `067f4ff` |
| `t3-hp/uboot-wifi-ota` ("uboot"), contains ebch | `3b62c91` |
| `t3-hp/usb-flasher-kit` ("usb") | `786b1a4` |
| `t3-hp/speaker-output` | `653141b` |

`file:line` below always means the file at these commits. A later tip needs a new look at the difference.

## 1. Verdict

**CONDITIONAL GO** for the merge work of Integration 2/2, under the checklist below.

**NO-GO today** for sealing the port, and for any update into a slot of a unit that has no USB. The candidate alone must not be the image of a sealed unit: finding C-1 lets one power cut during an ordinary update stop both slots.

The goal "zero brick risk" is reachable to a different degree for each part:

| Part | After all gates pass |
|---|---|
| Kernel and root filesystem | The running slot and the volume table are not written by an update. What remains is the unknown behaviour of BL2 with torn blocks of other volumes, which checks 0 to 7 on hardware have to answer |
| `/data` | A damaged volume costs settings, not the boot. Two exceptions can end remote access or updates: H-8 and M-13 |
| U-Boot | **Zero risk cannot be promised.** If the reserve block fails between the pattern test and BL2's own write, a loader that hangs is started forever (H-6). H1 to H8 lower this risk and do not remove it |

If a guarantee matters more than U-Boot updates, seal the unit with `CONFIG_MTD_UBI_OPENDOT_GUARD_UBOOT` off. Kernel, system and `/data` updates do not need it.

### Mandatory checklist for Integration 2/2

- [ ] 1. Merge ebch. The image contains only the LEB writer, and the image build fails if `opendot-ubi-install --writer` does not print `leb-change` (C-1, M-3).
- [ ] 2. The kernel guard refuses run-time changes of the layout volume and every `UBI_IOCVOLUP` (section 2).
- [ ] 3. `guard.rs` accepts the guard text with ` userdata` as well as without it, by exact comparison, and so do the tools that read it (H-1).
- [ ] 4. `S45opendot-ota` finds its keys when `userdata` is already mounted read-write at `/data` (H-2).
- [ ] 5. System and loader jobs run `S42opendot-data stop` before the first NAND write (M-1).
- [ ] 6. The USB flasher can write and verify a stamped pair of different loaders, and E3-11, E3-13 and E3-14 are committed with a passing `verify.sh` (H-3, H-4).
- [ ] 7. The image build has an explicit switch for `GUARD_UBOOT`, default off (M-2). Writable data stays off too until H-8 is fixed.
- [ ] 8. The conflict in `ota/src/service.rs` keeps the panic guard and covers loader jobs with it (M-7).
- [ ] 9. H1: merge `653141b`, add `/delete-property/ opendot,playback-enabled;` to the `-ram.dts`, use `--playback-disabled` for the RAM device tree (M-9).
- [ ] 10. All power-cut labs pass on the merged commit, `@@RESULTS@@` is replaced by those results, and the handover fixture is renewed (H-5, M-11).
- [ ] 11. The documents say the same as panel decision H4b (M-10).
- [ ] 12. H2a, H2b, H3 and H4a stay as decided (section 5).

Items 1 to 11 are open in the branches. Item 12 holds at the candidate and must be checked again after the merges.

## 2. Decision: should the guard refuse changes of the layout volume?

**Yes. Refuse them, in the same integration that brings the LEB writer.**

Reasons:

- With the LEB writer nothing in the running system has a reason to write the volume table. Saved lab logs show 0 table header writes, 0 data writes and 0 erases in all runs, including 92 with a power cut. The same install with `UBI_IOCVOLUP` changes the table six times.
- The guard still allows it: `cand:buildroot/patches/linux/0018-mtd-ubi-opendot-slot-write-guard.patch:358` returns `true` for every internal volume. `ubiupdatevol` is in the image and works on the inactive slot, so one manual command brings the danger of C-1 back.
- The danger does not depend on BL2. A cut between the two copies of the table makes a read-only attach fail with `EROFS`. The ebch lab shows this for Linux; OpenDot's U-Boot also attaches read-only, and by its source it fails in the same way.

How to do it:

1. `ubi_start_update()` returns `-EPERM` for **every** volume while the guard is enabled. This check comes first, before the update marker is set. `userdata` already has such a check in the data variant.
2. `ubi_opendot_guard_allows()` returns `false` for internal volumes. This is the second layer. Alone it is the wrong change: the refusal would come from inside `set_update_marker()`, which then already has `vol->upd_marker = 1` in memory.
3. The repair at attach stays allowed. `create_vtbl()` writes through `ubi_io_*` and does not pass this check. Without it a table that differs could never be repaired by Linux.
4. `UBI_IOCEBCH` and `UBI_IOCEBER` keep their present rules: inactive slot, LEB 0 and 1 of `cache`, and `misc` and the idle loader with `GUARD_UBOOT`.

Consequences to plan for:

- A slot volume with `upd_marker` 1 can then never be repaired without USB, and the LEB writer refuses it. The flasher must confirm marker 0 on all volumes before sealing (M-4).
- The guard lab expects `ubiupdatevol` on the inactive slot to work. That case turns into a refusal, checked by comparing the flash before and after.
- The baseline runs of the ebch lab with `volume-update-writer` need a lab kernel without the new refusal.
- Hardware check 5 in `cand:docs/buildroot.md` cuts the power during `ubiupdatevol`. It needs new text for the LEB writer.
- The flasher's kernel has no guard (`usb:tools/usb-flasher/build.sh:27` insists on that), so its `ubiupdatevol` still works.

## 3. Findings

Severity:

- **Critical**: an ordinary action plus one power cut can leave a sealed unit without a slot that starts.
- **High**: updates cannot work, a brick path needs one more fault, or a claim that the safety depends on has no evidence.
- **Medium**: a protection is missing or a safe state cannot be left without USB.
- **Low**: accepted limits, evidence quality, housekeeping.

### Critical

| ID | Where | Failure | Fix or gate |
|---|---|---|---|
| C-1 | `cand:buildroot/patches/linux/0018-…-guard.patch:358`; writer in `cand:bootctl-ubi/src/install.rs` | An update rewrites the volume table six times (12 header writes). A cut between its two copies makes the read-only attach fail, so U-Boot finds neither slot. Only a writable attach repairs this, and Linux does not start any more. Shown in the lab for Linux, for U-Boot from the source | Merge ebch, apply section 2, add the build check of M-3. Until then no update on a unit without USB |

### High

| ID | Where | Failure | Fix or gate |
|---|---|---|---|
| H-1 | `cand:bootctl-ubi/src/guard.rs:31-33` with the data variant of patch 0018 | With writable data the guard text is `cache boot_x system_x userdata`. The installer compares it exactly without that word and refuses **every** system update. Git merges both files without a conflict | Accept exactly the two texts, with unit tests for both and for any other word. Adapt `tools/bench-status.py` and the parsers of the Cannoli and ebch labs. Run one install on an image with writable data |
| H-2 | `cand:buildroot/board/cannoli/S45opendot-ota:152` with `data:…/writable-data/S42opendot-data:116` | S42 holds `userdata` mounted read-write, S45 mounts the same volume read-only. UBIFS refuses that with `EBUSY`, S45 reports `userdata did not mount`, and the control service never starts. No update is possible at all. No conflict shown | S45 reads from the existing `/data` mount if there is one, else mounts as now. Test both cases and the empty `/data` fallback |
| H-3 | `usb:tools/usb-flasher/opendot-flash.sh:300-310`, also in its uncommitted work | `uboot_b` is only accepted if `uboot_a` holds the **same file**. The A/B loader needs two different files, one stamped for each slot. H2 cannot be done, so U-Boot updates can never be switched on | A command for the pair: both FITs valid, right slot letter, one build, equal apart from the stamp. Read both back. Support the same for rollback, where the backup may be two identical files without a stamp. Lab case with a cut between the two writes: today `rollback begin` then demands that `uboot_b` gets the file of A |
| H-4 | `usb:tools/usb-flasher/opendot-flash.sh:248-251`, `:567-626`; `usb:docs/non-usb-update-plan.md:12`, `:604` | E3-11, E3-13 and E3-14 are open at the commit. A loader is checked for size and FIT magic only, not for the anti-rollback version. BL2 burns an eFuse for a version above 2, and nothing can undo that. Fixes exist as uncommitted files and look sound, but they have no recorded run | Commit, run `verify.sh` completely, repeat the dry run on the committed tip. Refuse any loader whose version is not exactly 2 |
| H-5 | `uboot:docs/uboot-wifi-ota.md:272` | The results section is the placeholder `@@RESULTS@@`. The last recorded runs of all six `matrix-*` cases, all eight `live-cuts-*` cases and `bad-images` failed. Later commits explain many of these as faults of the harness, but no passing run exists at `3b62c91`. Four live-cut cases ended with "no stable end" | Run every case of `lab.py` on the merged commit. Explain "no stable end" by its cause, not by a changed expectation. Until then `GUARD_UBOOT` stays off |
| H-6 | `uboot:docs/uboot-wifi-ota.md:245-252`, `:257` | Remaining brick paths of a loader update: BL2 loses the one try if `reserve_0` fails after the pattern test, and then starts a hanging loader forever; `misc` unreadable together with a damaged `uboot_a`; BL2's choice between two blocks after a cut is unknown | H1 to H8 on the unit that is sealed. If `h4-blank-newer` starts A, the feature stays off for good. Jakub accepts the remaining risk in writing, or seals with `GUARD_UBOOT` off |
| H-7 | `cand:docs/buildroot.md`, checks 0 to 7; `CLAUDE.md`, "The Echos" | No installed OpenDot has ever written the real NAND. The guard, a cut during a write and a moved block are untested on the chip. The repository also says that no unit has USB today, which contradicts the plan for this flash | Panel decision H4b: checks 0 to 7 on a unit with the same BL2, before any update without USB. Name the unit and prove its USB access with a RAM boot first, then correct the documents |
| H-8 | `data:docs/writable-userdata.md:164` | A `userdata` volume that hangs or crashes stage 1 is skipped for one boot only, and every later start needs about 21 minutes. In such a boot the guard allows only `cache`, so updates are refused and the volume cannot be wiped. A sealed unit never gets an update again. The hang exists without writable data too, but there OpenDot does not write the volume | Before sealing with writable data on: keep the skip until a mount has worked, and give the unit a way to update or to wipe the volume in this state, tested in the lab. Otherwise seal with `OPENDOT_WRITABLE_DATA=0` |

### Medium

| ID | Where | Failure | Fix or gate |
|---|---|---|---|
| M-1 | `data:docs/writable-userdata.md:155`; `data:…/S42opendot-data:144` | Only the document says that `/data` must be stopped before an update. Nothing calls it, for system or loader updates. The installer does refuse when UBI is read-only (`cand:bootctl-ubi/src/target.rs`) | Call it in both job types before the first write. A failure is logged and does not stop the update, as the document says. `/data` stays read-only until the restart |
| M-2 | `uboot:buildroot/patches/linux/0019-…:79-83` | `GUARD_UBOOT` is off by default and no switch of the image build turns it on. Somebody will edit the fragment by hand | `OPENDOT_UBOOT_UPDATES=0/1` like the switch for writable data, and `post-image.sh` checks the result in the kernel |
| M-3 | `cand:buildroot/board/cannoli/post-build.sh:262` | The writer is chosen by a Cargo feature. Only the lab checks which one is in the program | Run `--writer` in the image build, expect `leb-change` |
| M-4 | `ebch:docs/ota-ebch-hardening.md:62` | A slot with `upd_marker` 1 is refused by the installer for good | Pre-sealing check: marker 0 on all 17 volumes, two valid equal records in `cache` |
| M-5 | `cand:bootctl-ubi/src/control/daemon.rs:311-352` | The approval list is kept in `/run`. After a restart an older list with a valid signature is accepted if it contains the running build. The device remembers no highest version. Somebody with the control key can thus install an old signed build | Store the highest accepted sequence, for example in the `cache` record or in `/data`, or accept this in writing. No unsigned image gets through |
| M-6 | `cand:buildroot/board/cannoli/S45opendot-ota:137` | The control service is started once and not restarted after a crash. SSH then is the only way to get updates back | Supervise it with a limit on restarts, as for the agent |
| M-7 | `cand:ota/src/service.rs:207-235`, `:567`; `uboot:ota/src/service.rs:238` | Conflict: the candidate ends a job whose worker panics, the other side adds loader jobs. Taking one side loses the panic guard, or leaves loader jobs active forever | Keep both. Add a test in which a loader worker panics |
| M-8 | `uboot:docs/uboot-wifi-ota.md`, "Tools" | H4, H6 and H7 write raw blocks with `nandwrite` and `flash_erase`. The flasher has neither and refuses `misc` | Reviewed bench tool, limited to the blocks of `misc` and `uboot_*` that were chosen before. Test it on the synthetic NAND first |
| M-9 | `cand:buildroot/board/cannoli/mt8519-amazon-cannoli-ram.dts`; `post-image.sh:119`, `:122-124` | `653141b` allows playback in the `-ro.dts`, which the RAM device tree includes. It would then allow playback too. After the property is deleted there, the comparison of both device trees fails | Delete the property, pass `--playback-disabled` in line 119, ignore exactly this property in lines 122 to 124. The flasher rejects `--output speaker` in `satellite.args` (`usb:opendot-flash.sh:528` accepts any text) |
| M-10 | `cand:docs/ota-device.md:32`; `cand:docs/recovery-limits.md:92` | The first says that a cut at any point leaves the running slot bootable, which C-1 disproves. The second leaves updates without USB to Jakub, although H4b forbids them before checks 0 to 7 | Correct both with the merge of ebch |
| M-11 | `.github/workflows/` on all branches | CI does not run the guard, ebch or U-Boot labs on a NAND. No lab has the LEB writer, writable data and `GUARD_UBOOT` in one kernel | Combined lab run as a recorded gate for the merge commit; later a workflow started by hand |
| M-12 | `usb:tools/usb-flasher/build.sh:27` | The flasher needs a kernel without the guard. The branch merges cleanly, but the kit cannot be built from the integrated image | Build it from a named commit without the guard. Record this commit and the hash of the FIT in the plan |
| M-13 | `data:docs/writable-userdata.md:165`; `cand:…/S43opendot-improv` | A valid Wi-Fi profile for the wrong network replaces the one in the image, and a restart does not help. S43 does not look at the state of S42 | S43 needs the state `persistent`. Keep the previous profile and return to it when no network comes up in the boot after a change. Test this before sealing |
| M-14 | `cand:docs/bootctl.md`, state `no-record` | If both records in `cache` are lost, the unit may still start, but it refuses all updates and only USB brings them back | Pre-sealing check of both copies. Decide whether a signed order may write a new record |
| M-15 | Panel 2, D1 and D8; mega audit E8-01 | There is no licence file and the crates still say `GPL-2.0-or-later`. CI does not pin Rust 1.100.0. CI publishes GPL programs without their source | Not a brick risk. Settle D1 and E8-01 before anything is published, and D8 before the release image is built |

### Low

| ID | Where | Note |
|---|---|---|
| L-1 | `uboot:…/0019-…` (`attach.c`) | With `GUARD_UBOOT`, a copied block with an ECC error counts as damaged in **all** volumes. Cover this in the combined lab |
| L-2 | Panel decision H4a | A hang of the kernel during its own restart is not covered. Accepted by the panel. After sealing only a power cut helps |
| L-3 | `S45opendot-ota`, release keys | The keys on the unit can only be changed over USB. Keep a safe copy of the signing keys before sealing |
| L-4 | `cand:tools/watchdog-restart/` | The directory is still in the tree. No image patch comes from it, so H4a holds for the image |
| L-5 | Handover fixture | The run compared a relinked kernel, not the bytes of the clean image, and there is no saved passing check against the new fixture. It has to be renewed after the merges anyway. Closed on 26 December 2026: the fixture was renewed from the clean build, and the check passes against it |
| L-6 | Voice lab of the candidate | The ALSA runs failed on the integrated tree and on the control tree, with timing errors. No OTA gate, but nobody may call the audio labs green |

**Counts: 1 critical, 8 high, 15 medium, 6 low.**

## 4. What holds

### Protected areas

Read in patches 0018 and 0019, for a kernel with the guard:

| Area | Protection |
|---|---|
| Four BL2 copies, the raw partitions, the UBI partition as raw MTD | Opening for writing is refused, there are no MTD block devices, and all but UBI are read-only in the device tree |
| `reserve_0..2` | The same. With `GUARD_UBOOT` a fixed sysfs command may erase them in the allowed states |
| `tee*`, `scp_*`, `mcupm_*`, `idme_nand`, `persist` | No change and no move by wear levelling, on all branches |
| `misc`, `uboot_*` | As above. With `GUARD_UBOOT` only the permitted record and the idle loader |
| Running slot | Never writable |
| Volume table | Create, remove, resize and rename are refused. **Volume updates are not** (C-1) |
| Everything in an uncommitted boot | Only `cache` |

These protect against mistakes, not against a hostile root.

### Signatures, hashes and versions

- I found no way around the signature or SHA-256 checks in the system or loader path. The kernel itself verifies no signature. The installer checks the signed approval list, the running pair and the record before the first write (`cand:bootctl-ubi/src/install.rs:96-125`) and again before each step.
- The LEB writer has no silent fallback. `volume-update-writer` (`ebch:bootctl-ubi/Cargo.toml:39`) is a build-time feature and not a default.
- Downgrades are the open point (M-5). For loaders the lower limit is the running sequence; the same sequence may be installed again.

### Races

- `cache` is opened exclusively, so there is one installer at a time. Loader jobs wait for system updates and need a committed system.
- `misc` is written only with one atomic LEB change. The states before and after are both valid; the moment with two blocks is H-6.
- System trials end after 300 s without contact or 900 s without a commit. Loader trials are repaired by the service at 840 s and ended by the kernel at 900 s.
- `/data` has no lock against updates (M-1).

### Patches

Patch 0018 of data followed by 0019 of uboot applies to a clean 6.12.120 with offsets only, and so does the 0018 of the candidate. The combination has not been compiled.

### Lab claims compared with the logs

| Claim | Result |
|---|---|
| Cannoli 9/9 at `ee5b454` | **Confirmed.** The three earlier failed runs came from guest tools and were fixed by `b2b5833` and `ee5b454`. The hash of the guard patch in the log is that of the file |
| Stage 1 13/13 | **Confirmed**, run at `527056c`. Stage 1 and Buildroot files have not changed since |
| Handover 22/22 | **Confirmed.** The script ended with an error because it compared with the old fixture. The committed fixture has every line of the new output |
| Handover 12/12 | **Confirmed.** I ran it again: 12 passed |
| ebch 0/0/0 | **Confirmed**: 7 full steps and 92 cut cases, all zero. The baseline has 171 header writes, 1014 data writes and 170 erases, and two cases in which the read-only attach fails |
| U-Boot unit tests | **Confirmed.** I ran the `bootctl` tests again, none failed |
| U-Boot power cuts | **Not shown** (H-5) |

## 5. Panel decisions

| Decision | State at the candidate | For Integration 2/2 |
|---|---|---|
| H1 `INCLUDE_653141B` | Left out on purpose. Patches 0020 to 0022 are present; the agent refuses to play without the property | M-9. The defaults of `653141b` fit: ceiling −31 dBFS (`agent/src/speaker.rs:19`), Safe Mode locked by patch 0011, no sound without `--output speaker`. Check that `userdata/opendot/satellite.args` does not select the speaker. Quiet steps 1 to 12 come before spoken answers. The commit itself asks for Jakub's written decision before a flash |
| H2a `KEEP_EVIDENCE_NONE_UNTIL_TRACE` | Holds: `tools/micprobe/src/hardware/switch.rs:22` | Keep |
| H2b `OPTION_A` | Not examined beyond mega audit E5-04 | The owner of the microphone work confirms it |
| H3-dsp, H3-mic, H3-eq | No DSP firmware or driver in the image configuration. No equaliser needed for 1.0 | Keep |
| H4a `EXCLUDE` | Holds for the image (L-4) | No patch from `tools/watchdog-restart/` |
| H4b, no update without USB before checks 0 to 7 | The documents contradict it (M-10) | LEB writer plus section 2 lowers the table writes from 12 to 0. The checks stay necessary |
| D1 `MIT OR Apache-2.0` | **Not done** | M-15 |
| D2 separate process only | Nothing in the merges for this audit changes it | Keep |
| D5 no `refs/t3/*` | Holds: none on the remote | Never use `--mirror` |
| D8 Rust 1.100.0 in CI only | **Not done** | M-15 |
| D10 no weights in git | Holds: no model files tracked; the build fetches them with a hash | Check again after the merges |
| D3, D4, D6, D7, D9 | No effect on updates; not examined here | See the mega audit |

## 6. Merge order

Each step is its own merge commit with green host tests before the next one starts. Conflicts were found with trial merges against the candidate or against each other.

| Step | Merge | Conflicts | To do in this step |
|---|---|---|---|
| 1 | `ota-ubi-ebch-hardening` | None | M-3, M-10 |
| 2 | Own commit: guard refuses the layout volume and volume updates | – | Section 2, guard lab |
| 3 | `uboot-wifi-ota` | `docs/bootctl.md`, `ota/src/service.rs` | M-7, M-2. `GUARD_UBOOT` stays off |
| 4 | `writable-data-partition` | `ci.yml`, `README.md`, `post-build.sh`, `stage1/init`, `docs/buildroot.md`, `docs/recovery-limits.md`, `docs/upstream.md`, `tools/build-image.sh`, `tools/test-agent-image-https.sh`, `tools/test-rootfs-binding.sh`, `tools/ubi-guard-qemu/build-kernel.sh` | Use its variant of patch 0018 and **apply step 2 to it again**. H-1, H-2, H-8, M-1, M-13 in the same merge |
| 5 | `speaker-output` (`653141b`) | `image.yml`, `docs/audio.md`, `docs/buildroot.md` | M-9 |
| 6 | `usb-flasher-kit`, after H-3 and H-4 are committed there | None at `786b1a4` | M-12, correct the plan |
| 7 | Evidence | – | Renew the fixture, run the matrix below, replace `@@RESULTS@@` |

H-1 and H-2 are the reason for step 4 being one piece: git reports no conflict for either, the unit tests of each branch stay green, and the result cannot update itself.

### Flags of the release image

| Flag | Value for the first flash |
|---|---|
| `OPENDOT_OTA` | `1` |
| `volume-update-writer` | Never |
| `CONFIG_MTD_UBI_OPENDOT_GUARD` | `y` |
| `OPENDOT_WRITABLE_DATA` | `0`, unless H-8 is fixed and rows T3 to T6 passed with `1`. It can be switched on later by a system update |
| `CONFIG_MTD_UBI_OPENDOT_GUARD_UBOOT` | `n`. `y` only for H1 to H8, and afterwards only if all of them passed. Without H1 to H8 before sealing it can never be `y` on this unit |
| `CONFIG_WATCHDOG_NOWAYOUT`, `CONFIG_WATCHDOG_HANDLE_BOOT_ENABLED` | `y` |
| `OPENDOT_SATELLITE` | As decided for the release; `0` needs no model |

### Test matrix

All rows run on the one merged commit, with the commit and the kernel hash in the log.

| Row | Test | Writable data | `GUARD_UBOOT` | Passes when |
|---|---|---|---|---|
| T1 | Host tests of all crates and scripts, Rust 1.100.0 | – | – | No failure |
| T2 | Guard lab, every slot, trial and boot reason | 0 and 1 | off and on | `ubiupdatevol` is refused on every volume, the flash is unchanged, `UBI_IOCEBCH` works only where allowed |
| T3 | Stage 1 matrix | 0 and 1 | off | 13 of 13, plus a text with a foreign word that must reset |
| T4 | Cannoli lab | 0 and 1 | off and on | 9 of 9. With `1` the real S42 and S45 run together |
| T5 | ebch lab with cuts into slot A and slot B | 0 and 1 | off | 0/0/0, the running slot starts after each cut |
| T6 | `/data` lab, and an update while a program is saving | 1 | off and on | The update completes or refuses cleanly, no file is half written |
| T7 | All cases of the U-Boot `lab.py` | 0 and 1 | on | All pass; each cut ends in a stable state |
| T8 | System update and loader update at the same time | 1 | on | One is refused as busy. A worker that panics leaves no active job |
| T9 | Flasher `verify.sh`, with the loader pair, wrong slot letter, wrong version, cut between A and B, rollback | – | – | No failure |
| T10 | Image build | 0 and 1 | off and on | `--writer` is `leb-change`. The RAM device tree has no playback and no writable partition |
| T11 | Handover check against the renewed fixture | 0 | off | Passes in check mode |
| T12 | Attach with a torn table, then boot of the guarded kernel | 0 | off | The repair at attach still works with the refusal of section 2 |

## 7. Pre-sealing gate checklist

The state of the software for this checklist, with the image and the test matrix, is in [pre-sealing-readiness.md](pre-sealing-readiness.md).

For Jakub at the bench, on the unit that will be sealed. The Echo lock and the review rules of `CLAUDE.md` apply. Stop at the first line that fails and leave the port accessible.

**A. Before the first write**

- [ ] A1. The unit is named and `CLAUDE.md` and `docs/recovery-limits.md` say that it has USB.
- [ ] A2. The RAM flasher starts through BL2 twice from a cold start. It comes from the recorded commit without the guard and has the recorded hash.
- [ ] A3. A raw dump of the whole NAND was made **before** UBI was attached, and a backup of each volume after that.
- [ ] A4. The backup was read a second time from the unit, all SHA-256 values match, and a copy is on a second disk.
- [ ] A5. The four BL2 copies are equal and their full hash is recorded. **H1** (`h1-unit`) passes.
- [ ] A6. All 17 volumes have the expected names and sizes, `upd_marker` 0 and `corrupted` 0. The number of bad blocks is recorded.
- [ ] A7. Every loader that will be written has anti-rollback version 2. This is checked in the FIT by the tool, not by its name.

**B. Flash and way back**

- [ ] B1. Image, system and loaders come from the merged commit, and T1 to T12 passed on it.
- [ ] B2. One restore was practised: write a volume of the idle slot from the backup, read it back, start the unit.
- [ ] B3. `opendot-flash rollback begin` was run and accepted the state, before and after the loader pair was written. It needs both loaders: with a whole `uboot_a` and an incomplete `uboot_b` it refuses. It does **not** refuse a missing record and then assumes slot A, so compare both copies in `cache` yourself (B5).
- [ ] B4. Both slots hold a system that starts. Each was started and committed once.
- [ ] B5. `cache` has two equal valid records, and markers are 0 on all volumes.
- [ ] B6. Keys, CA, name and `satellite.args` were read back. `satellite.args` has no `--output speaker`.

**C. Hardware checks 0 to 7** of `docs/buildroot.md`, with the text for the LEB writer

- [ ] C1. Checks 0 to 6 pass. After each cut the raw dump shows no change in protected volumes.
- [ ] C2. Check 7: BL2 still loads U-Boot with a table block in each of the four states. This has its own reviewed procedure. If it fails or is not done, only the proof in [the plan](non-usb-update-plan.md#before-closing-the-case), cleared by `risk-reviewer`, can stand in for it.
- [ ] C3. A real update from Home Assistant into A and one into B, each with a power cut during the write and one without.
- [ ] C4. A build that cannot reach the network returns to the old slot by itself.
- [ ] C5. A second controller, a wrong signature and an older build are refused.
- [ ] C6. If writable data is on: a power cut while saving, a full volume, and a wrong Wi-Fi profile. The unit is reachable again each time without USB.

**D. U-Boot, H1 to H8**

Always, even if U-Boot updates stay off:

- [ ] D1. `uboot_a` holds the image for A and `uboot_b` the image for B, from one `make-uboot-pair.sh`. Both were read back in full and compared with the hashes.
- [ ] D2. The unit starts from cold with this pair, and the id in `/chosen` is that of the A image.

Only if U-Boot updates will be on:

- [ ] D3. **H2** `h2-baseline`: the guard says `stable a`.
- [ ] D4. **H3** `h3-erased`: Linux can erase all reserves; BL2 writes `reserve_0` after that.
- [ ] D5. **H4** `h4-copied-misc`, `h4-copied-uboot`, `h4-newer-behind`, `h4-newer-in-front`, `h4-blank-newer`. If the last one starts A, keep U-Boot updates off for good.
- [ ] D6. **H5** `h5-trial-b`, `h5-committed-b`.
- [ ] D7. **H6** `h6-hang`, `h6-unloadable`, `h6-late`, `h6-unconfirmed`, `h6-late-kernel`, `h6-unconfirmed-kernel`.
- [ ] D8. **H7** `h7-trial-a`, `h7-committed-a`, `h7-failed-a`, `h7-default-record`, `h7-both-zero`.
- [ ] D9. **H8** `h8-first-b`, `h8-synced-a`, `h8-second-b`, `h8-cut-at-arm`, `h8-cut-at-commit`.
- [ ] D10. `final` is the last probe and nothing wrote to `uboot_a`, `uboot_b` or `misc` after it. `tools/uboot-presealing.py check DIR` says `every check passed`.
- [ ] D11. Jakub has accepted H-6 in writing.

If any of D3 to D11 is open, seal only with `GUARD_UBOOT` off. The loader is then fixed for the life of the unit.

**E. Last look before the port is closed**

- [ ] E1. At least 50 cold and warm starts of the last loader without a watchdog reset.
- [ ] E2. After the last change of any part, a system update from Home Assistant worked. If D is complete, a loader update too.
- [ ] E3. The unit ran for several days. No UBI or ECC error in the kernel log, `ro_mode` 0, no new bad block.
- [ ] E4. The backup was read back once more and matches. The signing keys and the control key exist in two places.
- [ ] E5. Jakub writes down the decision to seal, with the commit, the image hashes and the open points that were accepted.

Consider sealing the case so that the test pads can be reached again. Everything the guard protects, and all remaining risks above, can only be repaired there.

## 8. How this was checked

- **Run:** `cargo test --test handover` of the candidate and all tests of uboot's `bootctl`, on copies outside the repository; both patch stacks on a clean kernel tree; trial merges with `git merge-tree`; comparison of the committed fixture with its log.
- **Read:** the code and documents of all branches at the points named here, the saved logs of the Cannoli, stage 1, handover, ebch, voice and U-Boot labs, and the uncommitted files of the flasher branch.
- **Not run:** kernel, image and QEMU builds, `verify.sh` of the flasher, `tools/test-uboot-presealing.py`, `tools/test-uboot-bundle.py` and `test_bl2.py`, which need tools or images that were not available here.
- **From the source only:** H-1, H-2 and the failing attach in U-Boot. H-1 and H-2 follow directly from an exact comparison and from the mount rule of UBIFS, but nobody has seen them on a running image.
