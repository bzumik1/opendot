# Pre-seal fixes for the OTA audit

The OTA and NAND safety audit (`docs/ota-safety-audit.md` at commit `efdfd16`, branch `t3-hp/ota-nand-safety-audit`) lists what must be fixed before a unit without USB takes updates. This branch, built on `t3-hp/writable-data-partition`, carries the fixes that belong to its own files and the patches for the files of the other branches.

| Finding | Where it is fixed | State |
|---|---|---|
| C-1, section 2 | patch 0018 of this branch; [`0001`](../tools/ota-preseal-patches/) for the variant without writable data | in this branch, and as a patch |
| H-8 | stage 1, `S42opendot-data`, `opendot-data-save`, patch 0018 | in this branch |
| M-13 | stage 1, `S41wifi`, `S43opendot-improv` | in this branch |
| H-1 | [`0002`](../tools/ota-preseal-patches/) | patch for the integration |
| H-2 | [`0003`](../tools/ota-preseal-patches/) | patch for the integration |
| M-1 | [`0004`, `0005`](../tools/ota-preseal-patches/) | patch for the integration |

"This branch" is `t3-hp/ota-audit-preseal-fixes`. The integrated tree contains it and has the patches `0001` to `0005` applied. The results on that tree are in [pre-sealing-readiness.md](pre-sealing-readiness.md).

Nothing here was run on an Echo. Every check below is a host test or a QEMU lab.

## The layout volume guard

**Question.** Should the write guard refuse every change of the UBI layout volume while the system runs, and with it every volume update (`UBI_IOCVOLUP`), also on the inactive slot?

**Decision: yes, unanimous.** The audit (Claude Opus 5.6) says yes in its section 2. A second analysis for this branch (Claude Fable 5.2), made from the kernel source and not from the audit's reasoning, comes to the same answer and adds no dissent. The independent reviews of this branch were asked to attack the decision; their answers are in [Review](#review).

### The second analysis

Read in `drivers/mtd/ubi/` of Linux 6.12.120:

1. **Who writes the table at run time.** `ubi_change_vtbl_record()` and `ubi_vtbl_rename_volumes()` write both copies, one after the other, with `ubi_eba_atomic_leb_change()` on the layout volume. Their callers are the creation, removal, resizing and renaming of a volume (`vmt.c`), the automatic resize at attach (`build.c`), and the update marker (`upd.c`). The guard already refused all of them except the marker.
2. **The marker has one way in.** `set_update_marker()` and `clear_update_marker()` are reached only from `ubi_start_update()` and the end of the update, and `ubi_start_update()` has one caller, `UBI_IOCVOLUP` in `cdev.c`. No kernel user of UBI (UBIFS, ubiblock, gluebi, NVMEM) starts a volume update.
3. **Where the refusal must sit.** `set_update_marker()` sets `vol->upd_marker = 1` in memory whatever `ubi_change_vtbl_record()` returns. A refusal that came only from the write of the layout volume would leave the volume marked as damaged in memory until the next attach, with reads failing. So the check is the first statement of `ubi_start_update()`, before anything changes, and it returns `-EPERM` for every volume.
4. **The second layer.** `ubi_opendot_guard_allows()` returns false for internal volumes, so a path to the layout volume that a later kernel might add meets a refusal in `eba.c` too.
5. **The repair stays.** A table whose copies differ is repaired during attach by `process_lvol()` and `create_vtbl()`, which write with `ubi_io_write_vid_hdr()` and `ubi_io_write_data()`, below the checks in `eba.c`. This must stay: a read-only attach with differing copies fails, and the writable attach of Linux is the only thing in the installed system that can heal it.
6. **What a cut costs.** The two copies are written one after the other. A cut in between leaves them different. Linux attached read-only fails then; so does U-Boot, which attaches read-only by its source. With the volume update an install changes the table six times. With atomic eraseblock changes it changes it never.
7. **What the refusal costs.** Nothing that the installed system needs: the installer of `t3-hp/ota-ubi-ebch-hardening` writes the slot with `UBI_IOCEBCH`. The cost is elsewhere and is listed below.

### What it means

- **A volume with `upd_marker` 1 cannot be healed by OpenDot.** A guarded kernel neither finishes nor restarts its update, so a marker left by an older kernel or by an interrupted `ubiupdatevol` stays until an unguarded kernel clears it. The check before sealing (audit M-4) must find marker 0 on all 17 volumes. The lab shows that the repair at attach keeps such a marker and that the refusal still holds.
- **This branch alone cannot install.** Its `opendot-ubi-install` still uses the volume update and now fails with `EPERM` before anything is written. The installer with atomic changes arrives with step 1 of the [merge order](#applying-the-patches); an image from this branch alone is not for a unit that should take updates.
- **`ubiupdatevol` is refused on every volume**, the inactive slot included. Tests and procedures that used it on a guarded kernel need the atomic writer or an unguarded kernel: the baseline runs of the ebch lab with its `volume-update-writer`, and hardware check 5 in [buildroot.md](buildroot.md#writes-to-nand), which is rewritten here.
- **The flasher is not affected.** Its kernel is built without the guard.

### In the patch

Both variants of [patch 0018](../buildroot/patches/linux/0018-mtd-ubi-opendot-slot-write-guard.patch) get the same two changes: the check at the top of `ubi_start_update()`, and `ubi_opendot_guard_allows()` false for internal volumes. `scripts/checkpatch.pl --no-tree --strict` of 6.12.120 reports 0 errors for both; it runs with `--no-signoff`, because the patch carries no sign-off until Jakub adds his.

The guard lab (`tools/ubi-guard-qemu`) checks, on the guarded kernel:

- `UBI_IOCVOLUP`, with data and with 0 bytes, on each of the 17 volumes in every kind of boot: `EPERM`, no flash write, `upd_marker` 0, contents unchanged;
- `D.layout.guarded`: after the attempt both copies of the table are where and what they were; the unguarded kernel rewrites both;
- `UBI_IOCEBCH`, `UBI_IOCEBER`, `UBI_IOCEBMAP`, `UBI_IOCEBUNMAP` and the direct write on the inactive slot work and read back, and the `cache` records can be changed, as before;
- `D.table.set` and `D.table.clear`: an unguarded kernel loses power between the two copies while it sets or clears a marker. The read-only attach of the guarded kernel fails without a flash write; its writable attach restores the table, refuses the volume update again, and an atomic change of the inactive slot and of the `cache` record works.

## A `userdata` that hangs (H-8)

[writable-userdata.md](writable-userdata.md#a-volume-that-does-not-mount) describes the result. In short:

- A marker in eraseblock 2 of `cache`, written with one atomic change, says that `userdata` did not mount. Stage 1 reads it before it touches `userdata` and leaves the volume alone, in every boot, until a mount has worked. The 21 minutes are paid once.
- The marker is set by `S42opendot-data` in the boot after six failed ones, before its single read-only try, and cleared when the try succeeds. A hang, a crash or a power cut leaves it set.
- A marked unit boots in normal time into ordinary committed boots and is reached over SSH with the key of the image.
- `S42opendot-data wipe userdata` erases the volume and lets UBIFS format it. For that the guard changed: a program may erase or unmap eraseblocks of `userdata` after a committed boot while UBIFS does not hold the volume; it can never write them. The wipe is refused in a boot in which a `retry` has just mounted the volume: the data is then readable and the marker is gone.

Two things the audit asked for are met only in part, and both are stated in the document:

- **A skipped boot takes no update.** The guard would allow one, but the enrolment is stored only on `userdata`: without it the installer has no approver key, the controller's install key is not accepted, and no update service starts or commits a trial. The first version of this text said that an update over SSH installs; round 3 of the review showed that it does not. The way back is the image's SSH key: `retry` or `wipe userdata`, restart, enrol again after a wipe, then update. Of the two things the task asks of a skipped unit, an update or a safe wipe, this is the wipe.
- **Root can now destroy an unmounted `userdata`.** Before, the character device could not be opened for writing. Root could already delete every file of the mounted volume, and the erase cannot plant data, so the guard's promise (no brick from a wrong command) holds. On a unit whose way back is TECHO5, the wipe removes TECHO5's data and needs Jakub's approval.

`tools/userdata-guard-qemu` runs the rule on whole boots (`skip.*`): a healthy volume after six failed boots, one that does not mount, one whose mount hangs, the wipe, and an image without its own access. For the hang, the NAND model `bootctl-ubi/lab/synthnand.c` got one more mode, `arm park read … <volume>`, which holds the first read of a data page of one volume until it is released. A read-only mount writes nothing, so the modes that hold a write could not stop it. Before, the model ignored `arm park read`: a read was never held, on a data page of a volume or on a page of a `cache` record. Now it holds both. No other lab arms `park` with `read` (the installer lab holds writes of headers and data), so no other case changes.

## A wrong Wi-Fi profile (M-13)

- In an image with `S42opendot-data`, `S43opendot-improv` starts only when `/run/opendot/data-state` reads exactly `persistent`. An image without that script has no such state and behaves as before.
- Stage 1 keeps every Wi-Fi configuration that a later source replaces in `/etc/wpa_supplicant/fallback.conf` (each on its own lines, also when a file does not end with a newline), and `S41wifi` adds its networks with a priority below every chosen one.
- The fallback networks must never cost the chosen ones. They come from files that OpenDot did not write (TECHO5's or Fire OS's configuration), and `wpa_supplicant` refuses a whole file for one line that it does not know. So `S41wifi` leaves out a fallback network whose block does not end or that is not a plain station network (a `mode` other than 0, which would let an old file start an ad-hoc network or an access point, or `disabled=2`), and when `wpa_supplicant` does not start with the fallback networks it is started once more with the chosen configuration alone, which is what the unit had before this change. The fallback is then lost as a whole for that boot; the log says so.

This differs from the audit's wording ("return to the previous profile when no network comes up in the boot after a change"). Nothing has to notice that the network stayed down and nothing has to be written back: `wpa_supplicant` joins the older network by itself when the stored one is not there. It does not help when the stored network exists but leads nowhere; [the limits](writable-userdata.md#limits) say so.

## Applying the patches

[`tools/ota-preseal-patches/`](../tools/ota-preseal-patches/) holds five patches made with `git diff`, and `SHA256SUMS`. They change files that this branch does not have, so they are applied during the integration, with `git apply --index`, on the trees named here. The steps are those of the audit's merge order.

| Step | Do | Patch |
|---|---|---|
| 1 | merge `t3-hp/ota-ubi-ebch-hardening` (`c4b75db`) into `t3-hp/integrated-v1-candidate` (`93f06e8`) | – |
| 2 | commit the guard change | `0001-c1-guard-refuses-volume-update.patch` |
| 3 | merge `t3-hp/uboot-wifi-ota` (`f3e272b`) | – |
| 4a | commit the four patches on the result of step 3 | `0002-h1-guard-text-with-userdata.patch`, `0003-h2-ota-keys-from-data-mount.patch`, `0004-m1-stop-data-before-system-update.patch`, `0005-m1-stop-data-before-loader-update.patch` |
| 4b | merge this branch | – |

Steps 4a and 4b belong together: a tree with writable data and without `0002` and `0003` cannot update itself (the audit's H-1 and H-2). Applying the patches first means that no commit is in that state. They do nothing wrong before the merge: both guard texts are accepted, `S45opendot-ota` mounts as before when `S42opendot-data` has not run, and the stop is skipped when the script is not in the image.

**The patches.**

- **`0001`** replaces patch 0018 of the candidate with the variant without writable data plus C-1, adapts the guard lab and its README, and rewrites the affected text in `docs/buildroot.md`, `docs/recovery-limits.md` and `docs/upstream.md`. `t3-hp/ota-ubi-ebch-hardening` has no patch 0018 of its own; the file is the candidate's, and `t3-hp/uboot-wifi-ota` has the same file. It applies to the candidate with or without step 1, and not after step 3. Apply it after step 1 all the same: the candidate's own installer uses the volume update, so the candidate with `0001` and without the ebch writer cannot install.
- **`0002` (H-1)** makes `bootctl-ubi/src/guard.rs`, `tools/bench-status.py`, the Cannoli lab (`bootctl-ubi/lab/cannoli/ota.py`) and the ebch lab (`tools/ota-ebch-qemu/lab.py`) accept exactly `cache boot_<x> system_<x>` and `cache boot_<x> system_<x> userdata`, where `<x>` is the slot that is not running, and nothing else. It needs the ebch files, so it applies after step 1.
- **`0003` (H-2)** changes `S45opendot-ota` and `tools/test-ota-init.sh`. It applies to each of the three branches.
- **`0004` (M-1)** adds `bootctl-ubi/src/data.rs` and calls `S42opendot-data stop` in the installer before the first write of a system update. It applies to each of the three branches.
- **`0005` (M-1, loader)** adds the same call before a U-Boot update is staged. It needs `0004` and the files of `t3-hp/uboot-wifi-ota`, so it applies after step 3.

| Tree | `0001` | `0002` | `0003` | `0004` | `0005` |
|---|---|---|---|---|---|
| candidate `93f06e8` | yes | no | yes | yes | no |
| ebch `c4b75db` | no | no | yes | yes | no |
| candidate + ebch | yes | yes | yes | yes | no |
| uboot-wifi-ota `f3e272b` | no | no | yes | yes | yes |
| candidate + ebch + `0001` + uboot-wifi-ota | – | yes | yes | yes | yes |

Checked with `git apply --check`, each patch after the ones before it. `t3-hp/uboot-wifi-ota` stood at `f3e272b` when the patches were made; the audit names `3b62c91`.

**Conflicts, from trial merges in a scratch clone.** The patches themselves apply without one. The merges conflict as the audit says, and `0001` adds four files to its lists:

- Step 3: `docs/bootctl.md` and `ota/src/service.rs` as in the audit, and now `docs/recovery-limits.md` and `docs/upstream.md`, where `t3-hp/uboot-wifi-ota` adds a line next to one that `0001` changes. Keep both: the changed line of `0001` and the added line.
- Step 4b: the audit's eleven files, and now patch 0018 and `tools/ubi-guard-qemu/README.md`. For both take this branch's file. Its patch 0018 is the variant with writable data with C-1 already in it, so the audit's "apply step 2 to it again" is done; `guard_test.py`, `guest.c` and `oracle.py` of the guard lab merge by themselves, because `0001` carries the same changes. In `docs/buildroot.md`, `docs/recovery-limits.md` and `docs/upstream.md` this branch's wording of the guard paragraphs is the newer one.
- In `.github/workflows/ci.yml`, keep the line of `0002` that runs `tools/test-lab-guard-texts.py` and this branch's line for `tools/test-wifi-fallback.sh`.

**What step 2 breaks on purpose.**

- `tools/ota-ebch-qemu/run.sh` runs the installer with both writers on the guarded lab kernel. The `volume-update` baseline fails there with `EPERM` after step 2. Run it with `EBCH_WRITERS=leb-change`, or give the baseline a kernel built from the candidate's patch 0018 through `EBCH_GUARD_KERNEL`.
- `LAB_WRITER=volume-update` of the Cannoli lab fails in the same way. Its provisioning uses `ubiupdatevol` on the unguarded kernel and is not affected.
- `opendot-ubi-install` built with the feature `volume-update-writer` cannot install on a guarded kernel.

**Patch 0019.** `t3-hp/uboot-wifi-ota` adds `0019-mtd-ubi-opendot-uboot-slot-update.patch` on top of patch 0018. It applies with `patch -F0` over both changed variants of patch 0018, with line offsets only, and it uses atomic changes, not the volume update. The three patches were not compiled together here; the kernel build of step 3 and of step 4b is that check.

**After step 4b**, before an image goes to a unit: one install on an image with writable data (the audit's H-1), `tools/ubi-guard-qemu/run.sh`, `tools/userdata-guard-qemu/run.sh`, the ebch lab with the LEB writer, and the check of M-4 (marker 0 on all volumes) on the unit. `docs/ota-keys.md` of the update branches still says that `userdata` can be written only under TECHO5 or at the USB flash; with writable data the enrolment can be written over SSH into `/data/opendot/ota/` in a `persistent` boot, which is also the way to enrol again after a wipe. That text should change with step 4b, and the enrolment over SSH has not been tried.

### H-1: the guard text

With writable data a committed boot reads `cache boot_b system_b userdata`. The installer compared the text exactly without the last word and refused every update. The patch adds the second text and keeps the comparison exact: unit tests accept both texts for both slots and refuse 37 others (another word, the word twice, a different order, the running slot, extra spaces, a trailing line). `tools/test-bench-status.py` and the new `tools/test-lab-guard-texts.py` check the Python parsers in the same way. `tools/stage1-qemu/lab.py` has its own list of texts for a kernel without the option and is left alone.

### H-2: the OTA keys and the data mount

`S45opendot-ota` mounted `userdata` read-only to read its keys. With `S42opendot-data` holding the volume read-write that mount fails with `EBUSY` and the service never starts. With the patch:

- if the last mount on `/data` is `ubi0:userdata` as UBIFS, it reads the keys from there and neither mounts nor unmounts;
- else, if `/run/opendot/data-state` exists, `S42opendot-data` has decided about the volume in this boot (read-only tmpfs, skipped, marked). S45 then logs `not enrolled: /data is not userdata in this boot (<state>)`, exits with 0 and does not mount `userdata` itself. This is stricter than the audit's "else mounts as now", and deliberate: a marked volume must not be mounted by a third script (H-8), and a mount that hangs in S45 would bring back what the skip rule removes;
- one state is not final: `pending`, when the mount takes longer than the 10 s that `S42opendot-data` lets the boot wait. S45 then returns at once, so the boot and `sshd` do not wait, and leaves a background wait that looks at the state once a second for at most 30 minutes. When the state is final it reads the keys from `/data` if `userdata` is there and starts the daemon, or logs that the unit is not enrolled. `S45opendot-ota stop` ends the wait, and a second `start` replaces it;
- `start`, `stop`, `restart` and the background wait take one lock, `/run/opendot-ota.lock`, so two of them never run at once: a stop cannot pass a start that is about to launch the daemon, and two starts cannot write the key file together. A start waits up to 10 s for the lock and then refuses with exit 1. A stop waits up to 5 s, then stops what it finds all the same and exits 1, so a start that hangs cannot keep the daemon alive. The background wait looks at its own file again once it holds the lock and does nothing when a stop or a newer start removed it; when it does not get the lock within 10 s it removes its file and logs that the unit is not enrolled. Neither the daemon nor the background wait keeps the lock open;
- else (an image without writable data) it mounts read-only as before.

`tools/test-ota-init.sh` covers the three cases, the empty `/data` (tmpfs) fallback, a `/data` that is another file system, a skipped state, a pending state that ends with `userdata` on `/data`, one that ends without it and one that is stopped, that no mount or unmount is called when `/data` is used, and the lock: a stop and a start during a slow start, a holder that does not end (for a start and for the background wait), and that the daemon does not keep the lock.

### M-1: stopping `/data` before an update

`bootctl_ubi::data::stop_before_update()` runs `/etc/init.d/S42opendot-data stop` for at most 30 s when the script exists, writes a line to the kernel log when it fails or runs out of time, and never stops the update. `0004` calls it in `install_after()` after the two preflights (approval, the running pair, the target, the guard, the install record) and after the start of the stream, and repeats the preflight after it, because the stop can take time. What follows is the lease, which is the first write to NAND. `0005` calls it in `uboot::receive()` after the manifest is verified and the image is read, before the bundle is staged. `/data` stays read-only until the restart.

Limits:

- An install that ends without success after the stop leaves `/data` read-only for the rest of the boot. A refusal is left to the preflight repeated after the stop and to the lease, so to a state that changed within the last moments; every earlier refusal comes before the stop. A failure is every later one: a stream that is cut, a hash that does not match, a check after the write, and for `0005` a refusal while the bundle is staged. The unit is then as after a stop by hand: it runs, saves nothing, and the next boot mounts `/data` read-write again.
- The stop can take up to 30 s, and the stream that has already started is not read in that time. A sender with a shorter time limit for a write gives up; the integration should measure the stop on an image with writable data (it is about 3 s when a save is in progress, 5 s more when a mount is).
- The unit tests cover the helper (missing script, success, failure, time limit, log line), not the two call sites. The integration should check one install on an image with writable data: the kernel log shows `opendot-data: read-only: stopped` before the first write.
- The later steps of a loader update that the OTA daemon runs itself (`arm`, `commit`, `repair`, `settle`) answer within a time limit and get no stop: 30 s would not fit. By then `/data` is read-only from the stop at `receive`, unless the unit restarted in between. Whether those steps need their own stop is open for the owner of `t3-hp/uboot-wifi-ota`.

## Review

Three rounds, each by a reviewer that had not seen the work before and got the diff, the patches and the questions, not the reasoning. Rounds 1 and 2 ran on the project's `reviewer` agent, which named its model as Claude Opus 5.5; round 3 ran on Claude Opus 5.6 at high effort, the model the task names.

**Round 1.** The layout volume guard: agrees, on the decision, on the place of the check and on the kernel code (no lock, reference or state left behind by the refusal). One blocker, in M-13: a fallback network that `wpa_supplicant` does not accept made it refuse the whole file, so the change that should keep a unit on the network could take it off. Fixed: blocks that do not end are left out, and a start that fails is repeated without the fallback networks. Three should-fix items, all taken in: `S43opendot-improv` looked at the store before `S42opendot-data` had decided; a mount that ends after the 10 s wait left `S45opendot-ota` without keys for the whole boot; and the stop of M-1 came before refusals that need no stop. The nits were wording in the documents and were taken in, except two that were judged to be no defects; round 2 looked at both and agreed.

**Round 2.** No blocker. The round 1 items are resolved, with one exception that became its only should-fix: the background wait of `S45opendot-ota` ran its start next to a `stop` or `restart`, which could leave a daemon after a stop or let two starts write the key file together. Fixed with the lock described under H-2. Four nits, all taken in: a fallback network of another mode, two places where this document said more than is true (the states of `S42opendot-data`, what else leaves `/data` read-only after the stop), and the sentence on the NAND model.

**Round 3.** No blocker. It agrees with the decision on the layout volume guard, with the guard patch, with the code of H-8, with H-1, H-2 and M-1 by reading, and with the apply guide; it dissents on one claim and has two findings in M-13. Three should-fix items, all taken in:

- This text and `writable-userdata.md` said that a skipped unit takes an update over SSH. It does not: the enrolment is on `userdata`. Both documents now say so and give the order of the way back.
- Stage 1 joined two Wi-Fi configurations without a line break when the first did not end with a newline, which put `}` and `network={` on one line. Fixed, with a case in `tools/test-rootfs-binding.sh`.
- A limit of M-13 had no name: after a power cut the unit can join an older fallback network and stay on it while that link holds. It is in the limits now.

Nits taken in: `wipe userdata` was accepted after a `retry` that had mounted the volume in the same boot (now refused, with a check in the lab); the background wait of `S45opendot-ota` left its file behind when it did not get the lock (now removed, with a test); and five limits that `writable-userdata.md` now names (a busy `cache` when the marker is cleared, a worker that is killed, `stop` during a `retry` or a wipe, a crash at the read-write remount, a power cut during the single try).

Left open, as gaps of the labs: the user-space helpers of the labs print `refused` for any error, so only the kernel-side cases prove `EPERM`; no lab cuts the power of a whole boot while the marker is set or cleared or during the wipe (unit tests cover the record alone); the state after six failed boots is given to the lab through the device tree and not reached by six boots; and no case runs the installer in a skipped boot.

The reviewer ran `tools/test-ota-init.sh`, `tools/test-wifi-fallback.sh`, the checksums and `git apply --check` on the three single trees. It did not build or run Rust, a kernel or QEMU. The three rounds that the project allows are used, so the changes made after round 3, which are the ones listed above, were checked by the author's tests and by no reviewer.

**A check that depends on timing.** `K.killed.2` of `tools/userdata-guard-qemu` kills the save helper after a random delay in 100 rounds and wants more than five kills and more than five finished saves. On a loaded machine one run had four kills (and no wrong result), so the case failed; alone it had seven and passed. The case is the parent branch's and is not changed here. Its margin is small and the threshold should be looked at by the owner of the lab.

**Not reviewed by anyone but the author:** a run on hardware, the base variant of patch 0018 in a kernel build, and patches 0018 and 0019 compiled together.
