# Slot writes that never rewrite the volume table

The installer of the [device side](ota-device.md) used to write the inactive slot with three volume updates (`UBI_IOCVOLUP`). Each one sets and clears the update marker of its volume, and each of those changes rewrites both copies of UBI's volume table. The writer described here erases and writes the logical eraseblocks (LEBs) of the two slot volumes one by one (`UBI_IOCEBER`, `UBI_IOCEBCH`) and leaves the volume table alone.

Nothing in this document has run on an Echo. The numbers come from Linux 6.12.120 on a synthetic NAND in QEMU ([lab](#the-lab)).

## Summary

| | volume update (`UBI_IOCVOLUP`) | LEB change (`UBI_IOCEBER` + `UBI_IOCEBCH`) |
|---|---|---|
| Changes of the volume table per install | 6 (3 updates × marker set and cleared) | 0 |
| Writes of a volume-table eraseblock per install | 12 VID headers, 72 data pages | 0 |
| Erases of a volume-table eraseblock per install | 12, in the background | 0 |
| Moments in which the two table copies differ | 6 | 0 |
| A power cut in such a moment | OpenDot's U-Boot cannot attach UBI and starts no slot; nothing in the boot chain before Linux attaches read-write | cannot happen |
| What marks a half-written slot | the record, the update marker | the record, the missing first LEB of the FIT, the hashes |
| Feature of `bootctl-ubi` | `volume-update-writer` | none (the default) |

The lab confirms the arithmetic: in 55 complete installs and 44 power cuts with the LEB writer it counted 0 writes and 0 erases of a volume-table eraseblock, and in 13 complete installs and 5 power cuts with the volume-update writer it counted 171 VID-header writes, 1014 data-page writes and 170 erases of one, the repairs of the table after two of those cuts included ([results](#results)).

The lab does not run Amazon's BL2. The LEB writer removes the table rewrite; it still leaves torn eraseblocks in `boot_*`, `system_*` and `cache` after a power cut, and in the slot volumes such an eraseblock can be the only copy of its LEB, with `copy_flag` set. What BL2 makes of that is [unknown](#what-stays-unknown-about-bl2).

## The risk

`ubi_change_vtbl_record()` (`drivers/mtd/ubi/vtbl.c:90`) is the only function that changes a record of the volume table at run time. It calls `ubi_update_layout_vol()` (`vtbl.c:63`), which rewrites LEB 0 and then LEB 1 of the internal layout volume (`UBI_LAYOUT_VOLUME_ID`, `0x7fffefff`), each as one atomic LEB change into a fresh physical eraseblock (PEB). On the Echo the table is 128 records of 172 bytes, 22,016 bytes, so each rewrite programs one VID header and six data pages.

A volume update calls it twice: `set_update_marker()` (`upd.c:41`, the call at `upd.c:58`) and `clear_update_marker()` (`upd.c:74`, the call at `upd.c:98`). The old installer started three updates (the FIT volume with length 0 to empty it, the system volume, the FIT volume), so one install made 6 changes of the table and 12 writes of a layout PEB, and UBI later erased the 12 PEBs they replaced.

Two things can go wrong there, and only the first depends on Amazon's code:

1. **BL2 reads the table.** Amazon's BL2 finds `uboot_a` and `uboot_b` through its own UBI code. Nobody outside Amazon knows how it treats a torn layout PEB, two table copies that differ, or a table PEB that moved. If it gave up, only USB could repair the unit, and `echo1` has no USB.
2. **A read-only attach fails when the copies differ.** This needs no assumption about BL2. Between the end of the write of the new LEB 0 and the end of the write of the new LEB 1, the two copies of the table differ. At attach, `process_lvol()` compares them (`vtbl.c:431-438`) and calls `create_vtbl()` to rewrite the second from the first. `create_vtbl()` writes through `ubi_io_write_vid_hdr()` and `ubi_io_write_data()`, and `ubi_io_write()` returns `-EROFS` when the device is in read-only mode (`io.c:248`). The attach then fails. A device is read-only when its MTD partition is not writeable (`build.c:753-756`). U-Boot v2026.10 has the same code (`drivers/mtd/ubi/vtbl.c:448-449`, `io.c:245`, `build.c:779-787`), and OpenDot's U-Boot attaches UBI read-only on purpose and refuses anything else (`bootloader/u-boot/src/board/opendot/cannoli/cannoli.c:217-241`). So after a power cut in one of those six moments OpenDot's U-Boot cannot read the record or any FIT, whatever BL2 did. Only a read-write attach repairs the table, and nothing before Linux makes one: stage 1 of this tree also insists on a read-only attach (`buildroot/board/cannoli/stage1/init:231-233`), and the stage 1 that attaches read-write under the write guard is loaded by the U-Boot that could not start. The lab reproduces this: [baseline cases](#results).

A torn write of the first copy (LEB 0) alone is harmless: the new PEB carries `copy_flag` and a CRC of its data, `ubi_compare_lebs()` (`attach.c:438`) keeps the older PEB when the CRC of the newer one is wrong, and both copies are then the old table. A torn write of the second copy (LEB 1) is not: the first copy is already new, the second falls back to the old one, and the copies differ as in point 2.

## What the kernel does for each call

All references are to Linux 6.12.120, `drivers/mtd/ubi/`.

- **Who changes the table.** The callers of `ubi_change_vtbl_record()` are the autoresize at attach (`build.c:806`), the update marker (`upd.c:58`, `upd.c:98`), volume creation, removal and resize (`vmt.c:320`, `vmt.c:400`, `vmt.c:539`) and the rename in `vtbl.c:146`. None of them is reached from `UBI_IOCEBCH`, `UBI_IOCEBER`, `UBI_IOCEBUNMAP`, `UBI_IOCEBMAP`, `UBI_IOCEBISMAP` or `UBI_IOCSETVOLPROP`.
- **`UBI_IOCEBCH`** (`cdev.c:429`) needs a read-write descriptor of a dynamic volume and exclusive access (`-EBUSY` otherwise). `ubi_start_leb_change()` (`upd.c:168`) collects the data in memory, and when the last byte has arrived `ubi_more_leb_change_data()` (`upd.c:380`) trims trailing `0xff` bytes and calls `ubi_eba_atomic_leb_change()` (`eba.c:1194`) once: a free PEB gets a VID header with a new sequence number, `copy_flag` 1 (`eba.c:1236`), the data length and its CRC (`eba.c:1237`), then the data; only then the LEB points at it and the old PEB is queued for erasure. Closing the descriptor before the last byte drops the change (`cdev.c:131-135`). A write error puts UBI into read-only mode (`eba.c:1256`).
- **`UBI_IOCEBER`** (`cdev.c:463`) unmaps the LEB (`ubi_eba_unmap_leb()`, `cdev.c:485`) and then runs all queued erasures before it returns (`ubi_wl_flush(ubi, UBI_ALL, UBI_ALL)`, `cdev.c:489`). An unmapped LEB costs nothing.
- **`UBI_IOCEBUNMAP`** (`cdev.c:508`, `ubi_leb_unmap()`, `kapi.c:681`) is the same without the wait. The writer does not use it: after a power cut an unmapped PEB that was not yet erased comes back, which the synchronous erase avoids for every LEB whose call returned.
- **`UBI_IOCEBISMAP`** (`cdev.c:522`, `ubi_is_mapped()`, `kapi.c:756`) reads the mapping in memory.
- **Fastmap** is off in the Echo's kernel: `buildroot/board/cannoli/echo64/configs/mt8519-612-base.config:124-125` selects `MTD_UBI` and `MTD_UBI_BLOCK` and does not select `MTD_UBI_FASTMAP`, whose default is off. No call writes a fastmap anchor.
- **Wear levelling and scrubbing** are the one way from these calls to a layout PEB. `UBI_IOCEBER` runs the queued work, `erase_worker()` asks for wear levelling (`wl.c:1144`), and the same flush runs it; `UBI_IOCEBCH` takes a free PEB and returns one, which asks for it too. The worker moves the used PEB with the lowest erase counter once the spread reaches `CONFIG_MTD_UBI_WL_THRESHOLD` (`wl.c:1061-1066`; 4096, the default, on the Echo and in the lab), and it does not care which volume the PEB belongs to. A move copies the LEB into another PEB (`ubi_eba_copy_leb()`, `eba.c:1307`) and erases the old one; the two table copies stay equal, but a layout PEB is written and another erased. The volume update rewrote the layout PEBs 12 times per install, so they never stayed the least worn; with the LEB writer they are never rewritten and will be among the first candidates once the threshold is reached. The [write guard](#the-write-guard) refuses the move.
- **The update marker.** While `upd_marker` is set, the kernel API refuses the volume with `-EBADF` (`kapi.c:410`, `554`, `598`, `634`, `694`, `730`, `765`), and so does a read through the character device (`cdev.c:188`). The LEB writer never sets it, so nothing in the kernel refuses a half-written slot volume. A read of a dynamic volume also never checks the data CRC (`eba.c:628-629`): an unmapped LEB reads as `0xff`, a mapped one returns what the flash returns, with `-EBADMSG` when the ECC fails.

## The writer

`bootctl-ubi/src/install/leb.rs` holds the order, `bootctl-ubi/src/install.rs` calls it. Everything around it is unchanged: the checks before the first write, the approval list, the record transaction and the final verification through the same reader that U-Boot's rules use.

1. **Record first.** Both copies of the A/B record in `cache` are rewritten with the target slot marked unbootable (atomic LEB changes, as before) and read back. From here on U-Boot does not start the slot, whatever its volumes hold.
2. **Empty the FIT volume.** `UBI_IOCEBER` on every LEB of `boot_<slot>`, 0 first, each followed by a check that the LEB is unmapped. Then the volume is synced and its attributes are checked.
3. **Empty the system volume** the same way, all 508 LEBs. Nothing of the old system survives next to a new one, and no LEB beyond the new image stays mapped.
4. **Write the system.** Every LEB must be unmapped before its `UBI_IOCEBCH`. The last LEB is held back until the SHA-256 of the received stream matches the approved build; then the written LEBs are read back and compared, the last LEB is written, and the whole image is read back in its exact length and compared with the approved SHA-256.
5. **Write the FIT.** LEBs 1 to N first, in the same way. LEB 0, which holds the FIT header, is written last, after the stream digest and the readback of the other LEBs, and after the installer has checked once more that the record, the running slot and the approval are what they were. Then the whole FIT is read back in its exact length. If that readback fails, LEB 0 is erased again.
6. **Verification and record.** The slot is opened and measured through the common verifier (FIT structure, the manifest's hash of the system), and only then both record copies are rewritten with the slot bootable.

The tail of the last LEB is not padded with zeroes: the kernel trims and pads to the page with `0xff`, exactly as a volume update does, and a chunk that is all `0xff` is not written at all. The rest of the volume is unmapped and reads as `0xff`. U-Boot and stage 1 hash exact lengths, so both accept the result as they accept a volume update; the lab compares the loader's FIT hash and stage 1's system hash on every boot.

The installer refuses a slot volume with `upd_marker` 1. Only a completed volume update clears the marker, and that rewrites the table, which this writer exists to avoid. The marker cannot appear through this writer; on a unit that an older installer left in that state, clearing it is a deliberate very risky step of its own.

## Power cuts

What the next boot finds, by the moment of the cut. "Record" is the A/B record in `cache`.

| Cut | Target slot afterwards | Why the unit starts the running slot |
|---|---|---|
| in the first record write | old slot, perhaps still bootable | the running slot is the active one in both possible records |
| before or during the erase of FIT LEB 0 | old FIT (the erase did not finish) or no FIT | record: unbootable |
| later in the erases | no FIT, system partly erased | record; no FIT header |
| during a system LEB | no FIT, system incomplete | record; no FIT header |
| after the system, during FIT LEBs 1 to N | no FIT header, system whole | record; no FIT header |
| during FIT LEB 0 | header absent, or a PEB with a wrong data CRC | record; FIT hash or signature fails |
| after FIT LEB 0, before the record | whole new slot | record: unbootable until the next install |
| in the second record write | whole new slot, bootable in one copy | the active slot did not change; the control service settles the copies |

Details of UBI that matter here:

- **A torn atomic change of a mapped LEB** (the record, the volume table): two PEBs claim the LEB. The newer has `copy_flag`, so the attach checks its data CRC and keeps the older one when it fails (`attach.c:438-540`).
- **A torn change of an unmapped LEB** (every slot LEB of this writer): one PEB claims the LEB, and a single PEB is never CRC-checked at attach. If its VID header was written, the LEB is mapped and reads return what was programmed, with or without an ECC error. That is a state a volume update does not leave behind a marker-free volume. It is why the erase comes first (so a torn LEB never mixes with an old one that would look whole), why FIT LEB 0 is last, and why the installer and U-Boot trust only hashes over exact lengths.
- **A torn erase.** UBI erases a PEB and rewrites its EC header. A PEB with neither header goes back to the erase list at attach; one with a valid EC header and an unreadable VID header whose data area is not empty is kept aside as corrupted and is not handed out again (`attach.c:941-1130`). Such PEBs add up, and the attach refuses a device on which more than one PEB in twenty is in that state (`attach.c:1213-1232`). Both writers erase in the same way, so this is not new. An interrupted erase may also leave the old content readable, so the old FIT can come back after a cut in step 2. The record already excludes the slot then, and the system volume has not been touched.
- **A PEB that reads back as erased but is not stable** is not modelled by the lab and not detected by UBI. The readback of every byte before the record is committed is the defence.

## The write guard

The guard (`0018-mtd-ubi-opendot-slot-write-guard.patch`) names the volumes that Linux may write, from `/chosen`: the inactive `boot_` and `system_` volumes and the record LEBs of `cache` on a committed boot, only `cache` otherwise.

- It hooks `ubi_eba_unmap_leb()`, `ubi_eba_write_leb()`, `ubi_eba_atomic_leb_change()`, `ubi_start_update()` and `ubi_start_leb_change()`. The LEB writer therefore passes exactly where the volume update did, and is refused in the same places: the lab runs it on the guard kernel, and the installer still asks the guard before it writes.
- It allows internal volumes, because a volume update must write the table. With the LEB writer as the only writer, the guard could refuse `ubi_eba_atomic_leb_change()` on the layout volume outright, which would turn "the installer does not write the table" into "nothing in the running system can". That is a change to the guard and belongs to its own review.
- It keeps wear levelling and scrubbing away from internal volumes (`ubi_opendot_guard_movable()`), and it refuses volume creation, removal, resize and rename. With the guard, the installer built with the LEB writer writes no layout PEB, and no wear-levelling or scrubbing move does. A volume update of an allowed volume still does: `ubiupdatevol`, or an installer built with `volume-update-writer`, rewrites the table under the guard as before.
- It does not cover the repair at attach (`create_vtbl()`). With the LEB writer the copies never differ, so there is nothing to repair.
- Without the guard the LEB writer still changes no table record, but wear levelling will move a layout PEB once the erase counters have spread by the threshold (above). The Cannoli installer does not run without the guard (`guard::require_installer`), so this concerns only other kernels and the labs.

## Trade-offs

In favour of the LEB writer:

- With the guard, no write and no erase of a volume-table PEB by the installer or by wear levelling. With or without it, no moment in which the copies differ.
- A received stream with a wrong digest never produces a complete image: the last system LEB and the first FIT LEB are held back until the digest matches.
- Less wear: an install erases the LEBs that were mapped and writes the LEBs of the image, plus four record writes. The baseline adds 12 layout PEBs.

Against it:

- **No update marker.** The baseline had two independent signs of a half-written slot, the record and the marker, and the marker made the kernel and U-Boot refuse every read. Now the signs are the record, the missing FIT header and the hashes. A unit whose record wrongly called a torn slot bootable would be stopped by U-Boot's FIT verification, or by stage 1's check of the system hash, not by UBI.
- **New on-flash states in the slot volumes**: PEBs with `copy_flag` 1 as the only copy of a LEB, and after a cut one such PEB with torn data. Linux and U-Boot v2026.10 read them like any other PEB. What Amazon's BL2 makes of them is unknown; it has no reason to read `boot_*` or `system_*`, but it may scan every PEB to build its tables. PEBs with `copy_flag` 1 are not new to it: every atomic change leaves one, so the layout volume and `cache` have held them on every unit that ever ran a volume update or changed the record.
- **Memory**: one LEB (258,048 bytes) is buffered in the kernel and one in the installer, instead of a streaming write.
- **The marker cannot be cleared** by this writer (above). A slot that an older installer left with `upd_marker` 1 takes no update over the air until that separate step has run.

## What stays unknown about BL2

- How BL2 scans UBI at all: whether it checks `copy_flag` and data CRCs, how it treats a PEB with a valid EC header and a torn VID header, and whether a torn PEB of another volume can disturb its search for `uboot_*`. This writer removes the table rewrite from the install; it does not remove torn PEBs in `boot_*`, `system_*` and `cache`, which the baseline also produced.
- BL2's record in `misc` and its choice between `uboot_a` and `uboot_b` are described in [Updating U-Boot over Wi-Fi](uboot-wifi-ota.md#what-bl2-does); how it reads UBI is still open there (H4).
- The record changes in `cache` are still atomic LEB changes, four per install, as before.
- "Zero table writes" is a statement about the installer and, with the guard, about wear levelling and scrubbing. Any other volume update on the running system, formatting, the flasher and a kernel without the guard are outside it.
- The lab models neither BL2 nor a real NAND cell: no read that returns wrong data without an ECC error, no unstable bits after an interrupted erase or program.
- The first run on hardware needs Jakub's written approval and the review that the Echo rules ask for.

## The lab

`tools/ota-ebch-qemu/` runs the Cannoli installer, the control service and the controller of the [device lab](ota-device-lab.md) on the synthetic NAND, with both writers, and counts what reaches the layout volume.

```sh
sh tools/ota-ebch-qemu/build-kernel.sh guard linux-6.12.120.tar.xz GUARD_PATCH
sh tools/ota-ebch-qemu/build-kernel.sh plain linux-6.12.120.tar.xz
export LAB_DROPBEAR_ROOT=... LAB_QEMU_IMAGE=...
sh tools/ota-ebch-qemu/run.sh
```

- `build-kernel.sh` builds the lab kernel with the guard (the running system) and without it (the loader and the provisioning), both with `synthnand-layout.patch`. That patch adds three counters to the synthetic NAND driver of the device lab, which is OpenDot's own code and not a patch against Linux: VID-header writes, data-page writes and erases of PEBs that belong to the layout volume. A write is counted when it reaches the driver, before an armed power cut decides whether it happens, so the count is never too low. They are kept with the flash content, so they survive every reset and power cut of a board, and the host reads them from the memory file without asking the guest.
- `run.sh` builds the guest once per writer (`LAB_WRITER=leb-change` or `volume-update` for `bootctl-ubi/lab/cannoli/build-guest.sh`, which checks `opendot-ubi-install --writer`) and runs `lab.py`. `EBCH_WRITERS` selects one writer, and board names after the script select boards. With `LAB_GUARD_OPTIONS=userdata` for `build-kernel.sh guard` and `LAB_WRITABLE_DATA=1` for `run.sh`, both labs run with [writable userdata](writable-userdata.md), and `userdata` may change too.
- After every step the host also scans the flash: the PEB number, erase counter, sequence number and content hash of the two layout PEBs must be the same as before (LEB writer), and only the target slot and `cache` may have changed (after a repair of the table in the baseline also `userdata`, where the provisioning guest puts the keys back).

For the LEB writer, a single counted write or erase of a layout PEB, or a layout PEB that moved, fails the run.

### Boards and cases

| Board | Writer | What runs |
|---|---|---|
| `ab` | both | Through the controller: update A to B, B to A, a trial ended by a power cut, a trial ended by the watchdog, three more updates. After each: trial, commit, plain restart. |
| `cut-b`, `cut-a` | LEB change | The write order of one install from the driver's log, then 22 power cuts into slot B and 22 into slot A, each followed by a complete install into the same slot, and a controller update at the end. |
| `base` | volume update | The count of one install from the driver's log, then five power cuts: three in the table rewrite, two in the slot volumes. |

A power cut is armed in the driver on the n-th write or erase of one class (VID header, data page, erase) of one volume. The operation is left undone (`none`), half done with the pages spoiled (`part`), done with a failing ECC (`parity`) or done (`full`), and the machine stops at once. The next start goes through the loader model (read-only attach, the C boot selector, the FIT check) and stage 1's checks. Each case requires: the loader chooses the running slot with the reason `normal`, the record names it active and bootable, the target slot holds an expected combination of FIT and system, a whole FIT never stands next to a system that is not its own, and the record never calls a slot without a FIT bootable. The LEB writer's cases require in addition that all four update markers are 0 and that the counters and the layout PEBs did not change; the baseline's cases report the markers and the counts.

Not covered by a case: a torn erase of a FIT LEB after the first or of the first system LEB, and the path that erases FIT LEB 0 again when the final readback fails.

### Results

Runs of 22 December 2026 on a local machine: Linux 6.12.120, the guard patch with the SHA-256 `c7d955be28754f48ec5091fb06bfe46e6ab70d5774113abaf9500f6600479439`, images of 134 pages (system, 3 LEBs) and 132 pages (FIT, 3 LEBs). Each writer ran in its own call of `run.sh`. Both runs used `lab.py` as it is in the tree. The volume update had run once before with a script that differed in one check of the LEB writer's write order, which the volume update does not reach, and gave the same counts in every case.

The synthetic NAND starts with the erase counter 4 in every PEB (`put_ec()` in `bootctl-ubi/lab/synthnand.c`), and a board makes far fewer than 4096 erases in a whole run (about 25 per install, at most 46 steps), so no two erase counters can have come 4096 apart: wear levelling did not start and the guard's refusal to move a layout PEB was not reached. That part of the claim rests on the kernel and guard source alone. The counts of the volume update include the table repairs by the provisioning guest after the two failing cuts, and a VID-header write that a cut left undone.

| Writer | Boards | Checked steps | Layout VID writes | Layout data pages | Layout erases | Layout PEBs |
|---|---|---|---|---|---|---|
| LEB change | `ab`, `cut-b`, `cut-a` | 99 | 0 | 0 | 0 | the same two PEBs with the same erase counters, sequence numbers and content after every step |
| volume update | `ab`, `base` | 20 | 171 | 1014 | 170 | moved in every install |

One complete install, from the driver's log:

| | LEB change | volume update |
|---|---|---|
| Order of the VID-header writes and slot erases | record ×2, erase FIT ×4, erase system ×4 (×5 in slot A), system LEBs 0 to 2, FIT LEBs 1, 2 and then 0, record ×2 | record ×2, **layout ×2**, erase FIT ×4, **layout ×4**, erase system ×4, system ×3, **layout ×4**, FIT ×3, **layout ×2**, record ×2 |
| Layout VID writes / data pages / erases | 0 / 0 / 0 | 12 / 72 / 12 |
| Data pages of system, FIT, record | 134, 132, 4, and no write to any other volume | not checked |

The seven controller cases of `ab` (A to B, B to A, a trial ended by a power cut, a trial ended by the watchdog, three more updates) passed with both writers: +0 / +0 / +0 each with the LEB writer, +12 / +72 / +12 each with the volume update.

#### Power cuts, LEB writer

Each case ran once into slot B and once into slot A, 44 cuts in all, with the same result in both slots. After every cut the loader chose the running slot with the reason `normal`, the record named it active and bootable, all four update markers were 0, the layout counters and PEBs were unchanged, and the complete install that followed passed, again with +0 / +0 / +0.

| Case | The cut | FIT | System | Record calls the slot bootable |
|---|---|---|---|---|
| `disable-first` | first record write of step 1, torn | old | old | yes |
| `disable-second` | second record write of step 1, failing ECC | old | old | no |
| `fit-wipe-before` | first FIT erase, not done | old | old | no |
| `fit-wipe-torn` | first FIT erase, half done | none | old | no |
| `fit-wipe-after` | second FIT erase, not done | none | old | no |
| `system-wipe-torn` | second system erase, half done | none | torn | no |
| `system-header-torn` | VID header of the first system LEB, torn | none | torn | no |
| `system-middle-torn` | data page 70 of the system, torn | none | torn | no |
| `system-middle-short` | data page 70 of the system, not written | none | torn | no |
| `system-last-before` | VID header of the last system LEB, not written | none | torn | no |
| `system-last-torn` | data page 133 of 134, torn | none | torn | no |
| `system-written` | right after the last data page of the system | none | new | no |
| `fit-first-before` | VID header of FIT LEB 1, not written | none | new | no |
| `fit-middle-torn` | data page 30 of FIT LEB 1, torn | none | new | no |
| `fit-head-before` | VID header of FIT LEB 0, not written | none | new | no |
| `fit-head-header-torn` | VID header of FIT LEB 0, torn | none | new | no |
| `fit-head-torn` | data page 31 of FIT LEB 0, torn | none | new | no |
| `fit-head-short` | data page 31 of FIT LEB 0, not written | none | new | no |
| `fit-head-last-torn` | last data page of FIT LEB 0, torn | none | new | no |
| `fit-written` | right after the last data page of FIT LEB 0 | new | new | no |
| `commit-first` | first record write of step 6, torn | new | new | no |
| `commit-second` | second record write of step 6, failing ECC | new | new | yes |

"None" is a FIT that the lab's reader refuses (no header, or a wrong hash), "torn" a system whose hash is neither the old nor the new one. In `disable-second` and `commit-second` the two record copies differ after the cut and the control service settles them on the newer one.

#### Power cuts, volume update

| Case | The cut | Layout VID / data / erases up to the next boot | What happened |
|---|---|---|---|
| `vtbl-first-copy-torn` | data page 3 of the first table copy, torn | +1 / +3 / +1 | The older copy won at attach. The loader chose the running slot. |
| `vtbl-between-copies` | first copy written, VID header of the second not written | +2 / +6 / +0 | **The read-only attach failed with `EROFS` and the loader started nothing.** A read-write attach from the provisioning guest repaired the table (+1 / +6 / +2); after that the loader chose the running slot, and `boot_b` carried the update marker. |
| `vtbl-second-copy-torn` | data page 3 of the second copy, torn | +2 / +9 / +0 | The same failure and the same repair (+1 / +6 / +3). |
| `system-middle-torn` | data page 70 of the system, torn | +6 / +36 / +6 | The loader chose the running slot. `system_b` carried the update marker. |
| `fit-middle-torn` | data page 30 of the FIT, torn | +10 / +60 / +10 | The loader chose the running slot. `boot_b` carried the update marker. |

The complete install after each of these cases passed, with +12 / +72 / +12, or +10 / +60 / +10 where a marker was already set.

What the two failing cases show and what they do not: the attach that fails is Linux 6.12.120 in the lab's loader guest, attached read-only as OpenDot's U-Boot attaches. U-Boot itself does not run in the lab; that its attach fails in the same way follows from its source (above), not from this run. BL2 is not modelled at all.

The [device lab](ota-device-lab.md) (`s1` to `s7`, eight cases) also passed on the same kernels with the LEB writer as the installer's default.

On 23 December 2026 the LEB writer ran again on the integrated tree, where patch `0018` also refuses every volume update: once with the default kernel (commit `a2204c33`) and once with writable `/data` in the kernel and the guest (`49199881`). In both runs the 7 steps of `ab` and the 46 steps each of the cuts into slot A and into slot B gave +0 / +0 / +0, and the layout PEBs did not move. The volume update cannot run on that kernel any more.

## Recommendation

For Integration 2/2: build the image with the LEB writer (the default of `cannoli-install`; `buildroot/board/cannoli/post-build.sh` needs no change) and with the write guard, and keep `volume-update-writer` only for the labs that compare the two. The volume-update writer should not run on a unit without USB, because of the read-only attach failure above.

Integration has to:

- rebuild and re-run this lab and the device lab against its own tree, with its guard patch;
- decide, with the guard's owner, whether the guard should refuse run-time changes of the layout volume;
- add the check `opendot-ubi-install --writer` to the image build or its tests, so that the writer of an image is a recorded fact (today only `bootctl-ubi/lab/cannoli/build-guest.sh` asks);
- treat the first install on hardware as a very risky step, on the unit and with the approval that the Echo rules require.
