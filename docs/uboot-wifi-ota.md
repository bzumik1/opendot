# Updating U-Boot over Wi-Fi

After the one USB session of the plan ("Option B") the service port of an Echo is closed for good. Everything OpenDot installs must then be replaceable over Wi-Fi, and that includes U-Boot in `uboot_a` and `uboot_b`. This document describes how that works, what makes it safe, what it cannot protect against, and what must be shown on hardware before the port is closed.

**Status.** Everything here ran in unit tests, in QEMU on a synthetic SPI-NAND and against an emulated BL2. **Nothing has run on an Echo.** The kernel option is off by default. The hardware checks [H1 to H8](#hardware-checks-before-the-port-is-closed) are open, and the port must not be closed on the strength of this feature before they pass.

**Sources.** The facts about BL2 come from a static analysis of the BL2 build whose SHA-256 starts with `376f67abac5b3027`. The analysis file is not in this repository; the parts that matter are repeated here. The numbering H1 to H8 and the wording of the checks were written for this document.

## Summary

- BL2 has its own A/B record in the volume `misc`. It is independent of OpenDot's record in `cache`, which only selects the Linux slot. OpenDot uses BL2's own trial mechanism: a new loader gets **one** try, and until Linux commits it, every reset leads back to the old loader.
- **An untested build is only ever tried in `uboot_b`.** `uboot_a` is only started as a copy of a build that has already run and been committed in `uboot_b`. The reason is BL2: when it cannot decide, it starts A.
- **The kernel decides what may be written**, not the updater. With `CONFIG_MTD_UBI_OPENDOT_GUARD_UBOOT` the slot write guard accepts three exact changes of 8 bytes in `misc`, writes to the loader slot that is not running, and one fixed erase of BL2's three reserve partitions. The first block of a loader slot, without which nothing in it can start, is only accepted when the whole image passes the kernel's check. Everything else stays refused.
- **Only `UBI_IOCEBCH` is used** for `uboot_*` and `misc`, so the UBI volume table is never rewritten.
- `anti-rollback-version` must be exactly 2, checked by the packing tool, the controller, the device's user space and again by the kernel. A higher number burns an eFuse; no code path accepts it.
- The control service commits a trial only with a signature of the controller over a fresh statement of the device, after the controller reached the device over the network. Without it the device goes back on its own within about 15 minutes. The kernel does not know this signature: it only demands that the armed build is the one that runs and that Linux is committed.

## What BL2 does

### Where things are

| MTD | Name | Offset | Length | Use |
|---|---|---|---|---|
| 0, 2, 4, 6 | `brhgptlk_0` to `_3` | `0x000000`, `0x100000`, `0x200000`, `0x300000` | `0x40000` each | the four copies of BL2; never written |
| 1, 3, 5 | `reserve_0` to `_2` | `0x040000`, `0x140000`, `0x240000` | `0xC0000` each | BL2's working copies of the record during a trial |
| 7 | `ubi0` | `0x340000` | `0x1FAC0000` | 17 UBI volumes |

`uboot_a` (volume 0) and `uboot_b` (volume 1) have 4 LEBs of 258,048 B each, 1,032,192 B. `misc` is volume 6 with 1 LEB. `tee1` and `tee2` are never written: BL2 copies `tee1` over `tee2` and has no second choice. `scp_*` and `mcupm_*` follow the loader slot, so both copies must be equal before the slot may change.

### The record

8 bytes at offset `0x360` of `misc`. There is no checksum.

| Offset | Content |
|---|---|
| `0x360` | magic `00 41 42 42` |
| `0x364` | version, only logged |
| `0x365` | slot A: priority in bits 3 to 0, tries in bits 6 to 4, successful in bit 7 |
| `0x366` | slot B, the same |
| `0x367` | recovery tries, only logged |

### The choice

1. Read `misc`. If the slot with the higher priority is successful, use this record. The reserves are not looked at.
2. Otherwise look at `reserve_0`, `reserve_1`, `reserve_2` in this order. An unreadable reserve is skipped. A reserve with the magic **replaces the whole record**. A readable reserve without the magic ends the search.
3. Without a valid record, assume A 15 and B 14 with three tries each.
4. Equal priorities start slot A.
5. If the better slot is not successful, take one of its tries. With none left, set its priority to 0 and use the other slot.
6. If something changed, erase the first reserve that can be written and store the record there. **BL2 never writes `misc`.**

Three consequences shape the whole design:

- **A committed loader has no fallback.** BL2 starts a successful slot again and again, whatever happens then. A loader that hangs after its commit is lost without USB. This is why a commit needs proof that this very build brought up Linux and the network.
- **A hang is only ended by the watchdog.** BL2 starts it with 30 s before it leaves; a real reset takes 30 to 60 s. Each reset takes one try.
- **A stale reserve is a trap.** After a trial of B, `reserve_0` still says "A successful, B without tries". If somebody then arms A in `misc` without erasing the reserves, BL2 reads the old reserve, starts A and believes A is *successful*: an untested loader without fallback. The kernel therefore refuses to arm before the reserves were erased and read back in the same boot.

## The states

The kernel compares three things at the attach of `ubi0`: the 8 bytes in `misc`, the build id in the stamps of `uboot_a` and `uboot_b`, and the build id that the running U-Boot left in `/chosen/opendot,uboot-build`. The reserves are never used as evidence. The result is one line in `/sys/class/ubi/opendot_uboot`:

| Text | Meaning | What the kernel allows |
|---|---|---|
| `stable X`, `stable X erased` | `misc` names X as top and successful, and X is running | on a committed Linux boot: writes to the other loader slot, in the order below. Erasing the reserves. After that, and after the checks below: arming the other slot |
| `armed Y` | armed in this boot, the restart is still to come | the repair |
| `trial Y` | the armed pair is in `misc` and Y is running | on a committed Linux boot: the commit. Always: the repair |
| `failed Y` | the armed pair is in `misc` and the other slot is running | the repair |
| `unproven Y` | armed, but which build runs cannot be told: the running loader left no valid id, or neither slot or both slots hold it. An empty, unreadable or missing slot holds no id | the repair |
| `repaired X` | repaired while Y was or may be running | erasing the reserves; a restart is needed |
| `none REASON` | the feature is off for this boot | nothing |

The reasons are `not-attached`, `no-build-id`, `volumes`, `no-memory`, `misc-read`, `misc-record`, `top-not-running` and `write-failed`. `volumes` means that `misc` is missing, or that a loader volume is missing while `misc` names a successful slot. `no-build-id` also appears only while `misc` names a successful slot. With an armed pair a missing build id or volume gives `unproven`, or `failed` when the other slot proves it, because a trial must end whatever the loader reported. The state is read from the first page of `misc` alone, as BL2 does, so a fault further back in the block cannot hide a trial. If this first page cannot be read, no deadline starts: a stable unit with a worn page would otherwise restart every 15 minutes. A trial in that state runs until the next restart, and BL2 has used its one try by then.

An id covers the letter of its slot, so two images never share one. One match is therefore enough for `trial` or `failed`, even when the other slot is empty or cannot be read.

After any failed write of `misc` the guard says `none write-failed` until the next boot. A commit that failed is not tried again: the trial ends by itself and the controller reports `trial_failed`.

The three changes of `misc` (X is running and successful, Y is the other slot):

| Change | Y | X | Condition |
|---|---|---|---|
| arm | `0x1F`: priority 15, one try, not successful | `0x8E`: priority 14, successful | `stable X erased`, committed Linux boot, Y passes the checks |
| commit | `0x8F`: priority 15, successful | `0x8E` | `trial Y`, committed Linux boot |
| repair | `0x0E`: priority 14, no tries, not successful | `0x8F` | any state with an armed pair, on any Linux boot |

All bytes of the LEB outside `0x365` and `0x366` must stay the same. The kernel compares the whole LEB. Equal priorities cannot be written because no change contains them.

### The order of writes to a loader slot

LEB 0 holds the start of the FIT. BL2 cannot load a slot whose LEB 0 is empty, and that is a fault it recovers from. The kernel therefore treats LEB 0 as the switch of the slot:

- LEBs 1 to 3 can only be changed or erased while LEB 0 is erased.
- LEB 0 can always be erased. It can only be written when the image that results passes the checks below, for A including the comparison with `uboot_b`.
- An empty change of a LEB, and `ubiupdatevol`, are refused.

So a slot that is not running holds either a checked image or nothing that starts, even if the updater is defective.

### Blocks that a power cut left half written

A cut in the last page of an atomic change can leave a new block whose data are right while their ECC is not. Linux reads such a page as an error (`EBADMSG`).

- **`misc`:** UBI normally trusts the CRC of the data, keeps the new block and erases the old, readable one. After that nobody could read or change `misc` any more. Patch 0019 therefore makes UBI treat a copy with an ECC error as damaged, so the older block stays. This applies to every volume, but only when `CONFIG_MTD_UBI_OPENDOT_GUARD_UBOOT` is set.
- **A loader slot:** a slot that is not running and cannot be read because of such an ECC error counts as `unreadable`; any other read error stops the update. The updater writes it again from the start, as it does with a slot that holds the wrong build. It is never armed in that state. This also applies to a loader without an OpenDot stamp: the updater refuses to overwrite one it can read, but not one that is unreadable.

### What the kernel checks

The same check runs before LEB 0 of a loader slot is written and again before the slot is armed.

- `uboot_Y` is a flattened device tree inside its 4 LEBs, with `conf-1` and `kernel-1`.
- There is exactly one property `anti-rollback-version` in the whole tree, in `conf-1`, 4 bytes long, and it is 2.
- There is exactly one OpenDot stamp, inside the payload of `kernel-1`. Its slot letter is that of the volume and its id differs from the running one.
- For A: all 4 LEBs equal `uboot_b`, apart from the slot letter and the id in the stamp and the hash values that follow from them.
- Before arming: all UBI work has been flushed to the flash, and the reserves were erased and read back in this boot.

The kernel does not check hashes. User space does (below), and so does BL2 when it loads the FIT. The kernel check exists so that a defect in the updater cannot arm something that is not a stamped OpenDot FIT for that slot with `anti-rollback-version` 2. It is no protection against an attacker: a program with root rights can build an image that passes these checks, and that image then runs once with full access to the flash and the eFuse. Only the signature check in user space tells our builds from others.

### The deadline

In `trial` and `unproven`, and when there is no memory to read `misc`, the kernel restarts the device 900 s after boot. Only a successful commit stops that. The kernel also does it in a `none` state if UBI found two copies of `misc` in this boot, because BL2 may have read the other one (limit 11). UBI erases the copy it rejects, so this restart happens once and not every 15 minutes, unless that erase fails every time. The control service repairs the record and restarts already after 840 s. Both the service and the kernel would have to fail for a trial to remain, and then any reset ends it, because BL2 has used the only try.

## The build id

`PLAIN_VERSION` is `2026.10` for every build and cannot tell two builds apart. U-Boot therefore contains a stamp of 64 bytes in `.rodata.opendot_stamp`:

| Field | Bytes | Content |
|---|---|---|
| magic | 16 | `OpenDot U-Boot 1` |
| sequence | 4 | little-endian number of the release |
| slot | 1 | `a` or `b` |
| label | 11 | text such as `2026.12.1`, padded with zeros |
| id | 32 | SHA-256 of the whole payload with these 32 bytes set to zero |

- The build script produces an **empty** stamp, so the build stays reproducible from the commit. `opendot-uboot pack` fills it in and makes the FIT. One production binary gives two images, `uboot_a.fit` and `uboot_b.fit`, which differ in the slot letter, the id and the FIT hashes. A running loader can therefore always be told from the copy in the other slot, even when both are the same release.
- U-Boot writes the id as 64 hex digits to `/chosen/opendot,uboot-build` only when the stamp is filled. It first removes any value a DTB brings along. `opendot,uboot` with the version stays as it was.
- `bootctl/src/uboot_stamp.txt` holds one example. The Rust code and the bench tools are both tested against it.
- `tools/make-uboot-pair.sh` packs only a production output whose source is the commit that is checked out, and only from a clean checkout (`production/SOURCE`, `tools/uboot-source-id.sh`).

## One update

The controller names a bundle. The first line of the table is the usual case; the second is needed when the device runs from B.

| Device runs | Steps |
|---|---|
| A | 1. write the new build to `uboot_b`, 2. try B, 3. commit B |
| B | 1. make `uboot_a` from the running `uboot_b`, 2. try A, 3. commit A, then the case above |

After a commit of B the older, proven build stays in `uboot_a` until the next update. There is no automatic copy, because there would be no older build left if a fault of the new one shows up later.

In detail, for a trial of Y while X runs:

1. **Check.** Linux is committed (`opendot,trial` 0, a committed boot reason, `fail-count` 0, `record-seq` not 0, the record in `cache` agrees), no system update is active, the guard says `stable X`, the running id is that of `uboot_X`, all four copies of BL2 have a SHA-256 from the signed bundle, and `scp_a` equals `scp_b` and `mcupm_a` equals `mcupm_b`. The bundle has a valid signature, its sequence is not below the running one, and the new loader trusts the same release keys as the running one.
2. **Write Y.** A slot that holds a complete FIT without a stamp is somebody else's loader and is refused. Otherwise the 4 LEBs are erased, LEBs 3, 2, 1 are written and LEB 0 comes last. Then the whole volume is read back and compared.
3. **Erase the reserves** and read them back. Before that, a fixed pattern is written and read, so that a reserve that cannot be written is found now and not by BL2.
4. **Arm** with one `UBI_IOCEBCH` of `misc`, after a new check of step 1.
5. **Restart.** BL2 takes the try, stores that in `reserve_0` and starts Y.
6. **Confirm.** The device signs a statement with the state, the running id, the 8 bytes in `misc` and in the reserves, the hashes of both slots, its boot id and both nonces. The controller compares it with the bundle and with the boot it left, opens a new connection to the device, and signs exactly this statement.
7. **Commit** with one `UBI_IOCEBCH` of `misc`. The device checks that nothing has changed since the statement.
8. **Erase the reserves** again. If this is cut off, the next boot does it.

If Y does not come up, BL2 starts X again. The control service then finds `failed Y`, writes the repair, erases the reserves and, if Y was A, writes `uboot_a` again from `uboot_b`. No controller is needed for this.

A system update and a loader update exclude each other: the installer and the control service refuse a system update while the guard is `armed`, `trial`, `unproven` or `none write-failed`, and a loader update needs a committed system.

### Keeping `uboot_a` usable

When both records are lost, BL2 starts A. So on a committed boot from B, the control service checks once per boot whether `uboot_a` holds a complete loader. If it does not (for example after a power cut during step 2 of a sync), the service makes it from `uboot_b` and reads it back. This never arms anything, and a failure is reported and not repeated in the same boot.

## The bundle

A text manifest, a signature of the approver's Ed25519 key, and the image for `uboot_b`:

```
opendot-uboot-bundle 1
version LABEL
sequence N
bytes 1032192
a BUILD_ID SHA256
b BUILD_ID SHA256
bl2 BYTES SHA256
signature HEX
```

- Only the image for B is sent. The device derives the one for A from it: slot letter, id, FIT hashes. The bundle names the SHA-256 of the result, so the derivation cannot drift between versions.
- The list of BL2 builds holds full SHA-256 values that were measured on a unit. Each must start with the known prefix `376f67abac5b3027`. An empty list is refused, and there is no option to skip the check.
- The FIT must have exactly the structure of the vendor's loader FIT: `conf-1`, `kernel-1`, load and entry `0x44E00000`, `arm64`, `compression = "none"`, `anti-rollback-version` 2, valid hashes, 1,032,192 B with zero padding. A raw `u-boot*.bin` is refused.
- A **new** release must also name `linux` as its `os`, like the vendor's FIT ([The `os` value](mainline-uboot.md#35-the-bl2-fit-container)). Only `opendot-uboot pack`, `message` and `seal`, `check_uboot.py --pair` and the two flashers, when a release is chosen, ask for it. The controller, the device and the recognition of an installed loader do not look at `os`, so an older bundle whose image names `u-boot` can still be loaded, confirmed and copied to A.
- An older release is refused by its sequence. The device keeps no counter: the running stamp is the lower limit. The same sequence is allowed, so a fault can be answered with a second build under the same number.

## Using it

On the workstation, with the approver's key:

```sh
OPENDOT_FIT_PUBKEY=... OPENDOT_FIT_PUBKEY_SHA256=... tools/build-bootloader.sh out/bootloader
cargo build --release -p opendot-ota-controller --bin opendot-uboot
T=target/release/opendot-uboot
tools/make-uboot-pair.sh $T out/bootloader 2026.12.1 12 out/uboot-12
$T bl2 bl2-0 bl2-1 bl2-2 bl2-3 > out/bl2.list
tools/make-uboot-bundle.sh $T out/uboot-12/uboot_b.fit out/bl2.list APPROVER_KEY.pem EXPECTED_PUBLIC out/2026.12.1.bundle
```

`bl2-0` to `bl2-3` are the four partitions of the unit, read once. They stay on the workstation; see [CLAUDE.md](../CLAUDE.md) for where backups may be kept.

The controller reads bundles from `STATE_DIR/uboot/*.bundle` when it starts. A file it cannot use is skipped with a line in its log and does not stop the others. The newest 32 are offered. Of several bundles with one sequence, only the first by file name is offered; the others and all older ones are still used to recognise a running build.

**Keep the bundle of every build that runs on a unit.** A device that runs from B can only get the next update after its running build was copied to A, and the bundle of that build is what allows this copy. Without it the update entity shows the note `running_loader_unknown`, and every update of that unit ends with the same error. The way out is to sign a bundle of that build again: the build is reproducible from its commit, and `uboot_b.fit` gives the same ids and hashes if the `opendot-uboot` of the same commit packs it. A later one can write another FIT around the same loader, with the same ids but other hashes. When the approver's key changes, sign the bundles of all running builds again with the new key.

The image of an older build can name `u-boot` as its `os`. `tools/make-uboot-bundle.sh --existing`, with the other arguments as above, signs such an image again. Use it only for a build that already runs on a unit, never for a new release. It also takes the `opendot-uboot` of the commit of that build. For a new release the script refuses such an older tool, because it does not check `os`.

Then either Home Assistant shows a second update entity for the device, "U-Boot", or the command line does it:

```sh
$T status SOCKET
$T install SOCKET REQUEST DEVICE 2026.12.1-12
$T result SOCKET REQUEST
$T allow-retry SOCKET REQUEST DEVICE 2026.12.1-12
```

A build that failed a trial in B, or whose trial ended without an answer, is refused on all devices until `allow-retry`. A failed copy into A (`sync_failed`) ends the job but blocks nothing. The controller keeps the job in its own file, `STATE_DIR/uboot.journal`. An older controller ignores this file; a trial that is open at that moment is then never confirmed and ends by itself.

The controller asks the device for its loader state once per boot, after each step and otherwise once a day. More would read the same blocks of `misc` and `uboot_*` again and again. The kernel does not move these blocks, so reading wears them (below).

## Decisions

Two independent reviewers (Opus and Fable) designed the interface with the author in three rounds and agreed on every point below.

| Question | Decision | Reason |
|---|---|---|
| Who enforces the protocol? | the kernel, with a state machine and exact changes of `misc` | an updater defect must not be able to write another record |
| Which slot is tried first? | B; A only as a copy of a proven B | every undefined case of BL2 ends in A |
| Is A made equal right after a commit of B? | no, only as the first step of the next update | keeps the older build as long as possible |
| How is the running loader known? | a stamp with an id per build **and** slot | with equal images `failed` could not be told from `trial` |
| Are the reserves evidence? | no | BL2 writes them, they can be stale, and a cut can tear them |
| How are the reserves erased? | one command in sysfs, fixed offsets, no `/dev/mtd*` | the DTS keeps all partitions but `ubi0` read-only, and no program gets a writable MTD device |
| What must precede a repair? | nothing but the armed pair | a repair must also work when Linux itself is not committed |
| How does BL2's identity get checked? | full hashes from the signed bundle | only a prefix is known here, and guessing the rest would be worse than refusing |
| Where is the lower limit of the version? | in the running stamp | no extra state that a power cut can damage |
| Is the option on by default? | no | it is only useful with stamped loaders in both slots, which need USB once |

The device tree does not change. `reserve_0` to `reserve_2` stay `read-only`; the kernel erases them through the master device after checking name, offset and length.

## Limits

These remain even when everything works as described.

1. **Units without USB cannot start to use this.** The first stamped loaders must be written to both slots over USB. Without them the guard says `none top-not-running` or `none no-build-id` and refuses everything. At the time of writing neither `echo1` nor the former bench unit has USB.
2. **A bad loader that passes its trial stays.** The trial shows that the build starts Linux, reaches the network and is confirmed. A fault that appears later, for example only on a cold start or in one start of a hundred, has no fallback. Before a release, start the same binary many times on a unit that has USB.
3. **`misc` and the loader blocks do not move.** The guard keeps them in place, because BL2's handling of moved blocks is unknown. Reads slowly disturb them, and no scrubbing refreshes them. Each update writes new blocks. How many reads the flash tolerates has not been measured.
4. **BL2's reading of UBI after a power cut is unknown.** An atomic change leaves two blocks of one LEB for a moment. The lab assumes four different rules for BL2, and none of them leads to an untested or a damaged loader without a fallback. H4 checks which rule applies. It tests a newer block without data and two complete blocks. No check on hardware covers a newer block with right data and a wrong ECC, because the tools cannot write one.
5. **`misc` unreadable to BL2.** BL2 then assumes A with three tries, and later B. When both are used up it starts A. If `uboot_a` is damaged at that moment, the device does not start. This needs two independent faults, and a boot from B repairs `uboot_a` first. A power cut while `uboot_a` is armed can bring this state about for a moment: if BL2 takes the new, still empty block of `misc`, it tries the new `uboot_a` up to three times instead of once and then starts B. That `uboot_a` is the same build as the proven one in B, and Linux cleans up afterwards. If only a later page of `misc` fails, BL2 and the guard still see the record: a trial ends at its deadline and X starts, but no change of `misc` is possible any more, because the guard cannot show that the other bytes stay as they are. Updates of U-Boot are over on that unit.
6. **BL2's used try can get lost.** The one try is only counted if BL2 finds its own record again. That fails when
   - `reserve_0` is blank but cannot be written: BL2 stores the record in `reserve_1`, and the blank `reserve_0` hides it;
   - none of the reserves can be written;
   - `reserve_0` was written but cannot be read afterwards, alone or together with the others.

   In these cases a loader that **hangs before Linux, or that BL2 refuses,** is tried again and again, and the unit is lost without USB. A loader that reaches Linux is still ended by the deadline and the repair. The pattern test in step 3 writes and reads every reserve before arming, so what remains is a reserve block that fails between this test and BL2's own write, seconds later. Faults of `reserve_1` and `reserve_2` alone, and a `reserve_0` that can neither be written nor read, are harmless.
7. **The TEE.** BL2 copies `tee1` to `tee2` by its own rules. OpenDot writes neither.
8. **The checks of BL2 in the FIT** beyond the hash of `kernel-1` are not known. A FIT that BL2 rejects ends in the fallback.
9. **The eFuse.** The version stays 2 for good. Raising it needs Jakub's decision and a different tool.
10. **A change of the release keys** in U-Boot is refused by this path.
11. **A power cut during a change of `misc`** can leave two blocks, of which BL2 and Linux may choose different ones. The guard can then say `none top-not-running` and refuse everything. Linux keeps one of the two blocks, so the next restart decides it, and the kernel makes this restart itself 900 s after boot.
   - During the commit, one boot can run X while Linux reads "Y is successful". Both loaders are proven at this point.
   - During the arming, one boot can run the untested Y while Linux reads "X is successful". Y cannot be committed. After the restart X starts.

## Tests

| What | Where |
|---|---|
| BL2's choice, all changes of the record, FIT refusals, bundles, state machine, power cuts on a model flash | `bootctl/src/{bl2,fdt,uboot_fit,uboot_bundle,uboot_ota}.rs` |
| Control service, installer, refusals during a system update | `bootctl-ubi/src/control/loader_tests.rs`, `bootctl-ubi/src/uboot.rs` |
| Controller: order of the steps, lost answers, restarts, retries | `ota/src/{loader,loader_journal}.rs`, `ota/src/service/loaders_tests.rs` |
| Home Assistant entity | `tools/ha-uboot-check.sh` |
| Bundle tools | `tools/test-uboot-bundle.py` |
| Stamp in U-Boot | `bootloader/u-boot/tests/test_opendot_stamp.c`, `tools/test-load-slot.sh` |
| The real kernel with the guard, the real Rust code and an emulated BL2 on a synthetic NAND | [`tools/uboot-ota-qemu/`](../tools/uboot-ota-qemu/README.md) |
| Tools for the hardware checks | `tools/test-uboot-presealing.py` |

### Results on 22 December 2026

All runs are on the final state of the code. "Checks" are single assertions; a kernel check can cover a whole flash comparison.

| Suite | Result |
|---|---|
| Rust workspace | 975 tests pass, 7 ignored |
| `bootctl-ubi` with the installer | 91 tests pass |
| Agreement of the two BL2 models | 414,016 selections and 12 images, no difference |
| Bundle tools, Home Assistant entity, hardware check tools | 20, 79 and 360 checks pass |
| Stamp and slot tests on real U-Boot builds | 219 checks pass, 3 skipped because their optional inputs were not given |
| QEMU lab, 35 cases | 61,919 checks in 767 kernel boots, no failure |
| of these: `matrix-*` | 533 cut states of 8 steps, 2,952 start sequences over four BL2 rules, 460 Linux boots from them |
| of these: `live-cuts-*` | 86 real power losses of the model equal the replay byte for byte |
| Existing guard lab, U-Boot option off (23 December) | 79 of 79 cases, 25,955 checks, after a fix to the test (below) |

### Results on the integrated tree, 23 December 2026

The rows above belong to the branch that added the U-Boot updates. These belong to the tree with patches `0018` and `0019` together, the LEB writer and the refusal of every volume update:

| Suite | Guard options | Commit | Result |
|---|---|---|---|
| Rust workspace and the crates outside it | – | `8bab129e` | 1,489 tests pass, 26 ignored |
| Guard lab | neither | `a2204c33` | 81 of 81 cases, 26,112 checks |
| Guard lab | U-Boot | `a2204c33` | 81 of 81 cases, 26,228 checks |
| QEMU lab, 35 cases | U-Boot | `a2204c33` | 61,919 checks, no failure |
| QEMU lab, 35 cases | `userdata` and U-Boot | `a2204c33` | 61,919 checks, no failure |
| `userdata` lab | `userdata` and U-Boot | `a2204c33` | 106 of 106 cases, 33,853 checks |

The bundle tools were also run on a stamped pair built from this tree with a throwaway key. That pair is not the one for a unit.

In the guard lab of the U-Boot branch `A.b.t0.trial-load-failed` had failed in 2 of 41 runs: the test counted flash writes during an operation that the guard refused. The operation was refused both times and the data did not change. A control run without any operation saw UBI's own wear levelling copy a block in the same window, so the test now waits until the flash is quiet before it counts. The case then passed 30 more runs, which alone would prove little for so rare a failure.

`matrix-sync` contains the one known case with more than one start of the new `uboot_a` (limit 5). `bl2-reserve-faults` contains the known exposures of limit 6. The lab found no other state without a way back.

## Hardware checks before the port is closed

These checks need a unit with working USB, a complete backup of it, and Jakub at the bench. They write raw NAND blocks and arm loaders that hang on purpose. **None of them may run on a unit without USB**, and today no unit has it. Each step runs under the Echo lock and the review rules of [CLAUDE.md](../CLAUDE.md).

The way back is the same for every step: start the RAM system of the USB flasher through BL2's download mode, which does not depend on `misc` or `uboot_*`, write the saved `misc` block and both loaders, and read them back.

### Tools

| Tool | Runs on | Purpose |
|---|---|---|
| `tools/uboot-presealing-probe.sh NEW_FILE` | the Echo, in OpenDot or in the RAM system | reads the state, writes nothing to NAND; the output has no serial number and no address, only 8 hex digits of a hash of `idme_nand` |
| `tools/uboot-presealing.py check DIR` | workstation | judges a folder of probes; ends with an error until every check passed |
| `tools/uboot-presealing.py hang SOURCE NEW` | workstation | makes a U-Boot that hangs in its first instructions, to be packed and signed like any other build |
| `tools/uboot-presealing.py broken FIT NEW` | workstation | flips one bit of the kernel, so BL2 must refuse the FIT |
| `tools/uboot-presealing.py block DUMP NEW ...` | workstation | makes a UBI block of `misc` or `uboot_*` with another record, a higher sequence number, the copy flag, or blank data |
| `tools/uboot-presealing.py select MISC R0 R1 R2` | workstation | says what BL2 should do with a record, to be asked before each raw write |

A probe names the unit by 8 hex digits of a hash, and the boot and the kernel in the same way, so `check` can refuse probes of another unit, of the same boot under two names, or of another kernel. Name each probe as in the table below and put all of them in one folder. The probes and the block dumps belong with the backups of the unit, not in the repository.

The raw blocks for H4, H6 and H7 are written with the commands `bench` and `block` of `opendot-flash` in the USB flasher ([usb-flasher-kit.md](usb-flasher-kit.md#hardware-checks-h1-to-h8)). They check the unit, the block and the file, and have run only on a synthetic NAND. Do not call `nandwrite` or `flash_erase` by hand. A second block of the same LEB goes into a block that UBI lists as free: one with a lower and one with a higher number than the block in use.

### The checks

| | Probe | What to do | What must be true |
|---|---|---|---|
| **H1** identity | `h1-unit` | probe before anything is written | four equal copies of BL2 with the known prefix; 17 dynamic volumes; `scp` and `mcupm` equal in both slots; `misc` names a successful slot. The full SHA-256 of BL2 goes into the bundle |
| **H2** first loaders | `h2-baseline` | write `uboot_a.fit` to `uboot_a` and `uboot_b.fit` to `uboot_b` from one `make-uboot-pair.sh`, read both back, start OpenDot | the guard says `stable a`, and the id in `/chosen` is that of the A image. This also shows that `ubi0` attaches writable under the guard on real NAND |
| **H3** reserves | `h3-erased`, `h5-trial-b` | stop the control service, write `erase` to `/sys/class/ubi/opendot_uboot_reserve`, probe; later compare with the trial | Linux can erase all three reserves; BL2 can write `reserve_0` after a Linux erase, and Linux can read what BL2 wrote |
| **H4** UBI in BL2 | `h4-copied-misc` | with B committed, replace the `misc` block by one with the copy flag | B starts, so BL2 reads such a block |
| | `h4-copied-uboot` | the same with a block of `uboot_b` | B starts |
| | `h4-newer-behind`, `h4-newer-in-front` | with A committed and a good build in B, add a newer block of `misc` with the record `8e1f` behind and in front of the old one | Linux runs again without help, whichever block BL2 used; the output says which |
| | `h4-blank-newer` | with B committed, add a newer block of `misc` with a valid header, the copy flag and blank data | **B starts.** If A starts instead, BL2 trusts a block that a power cut left incomplete. The feature then stays off |
| **H5** trial of B | `h5-trial-b` | install a second build over Wi-Fi, without the controller's commit | the guard says `trial b`, the id is that of the new build |
| | `h5-committed-b` | let the controller commit, restart, probe | `stable b`, and `misc` names B |
| **H6** fallback | `h6-hang` | from A, install a signed build made with `hang` | the watchdog resets, A starts, the service has repaired `misc`. Note the time from the reset to the start of A |
| | `h6-unloadable` | write the output of `broken` to `uboot_b` and arm it with `block --record 8e1f --sqnum 1` | the same |
| | `h6-late`, `h6-unconfirmed` | from A, install a good build with the controller stopped after the request; take the first probe in the trial so that it ends between 720 and 840 s after the start of Linux, the second one after the fallback | the trial was still alive shortly before the limit of the control service, which ends it at 840 s; A starts, `misc` is repaired |
| | `h6-late-kernel`, `h6-unconfirmed-kernel` | the same with the control service stopped as soon as the trial runs; the first probe ends between 850 and 900 s | the trial outlived the limit of the service, so only the kernel ends it, at 900 s; A starts, `misc` is repaired. The console shows `the trial was not committed in 900 s` |
| **H7** trial of A | `h7-trial-a`, `h7-committed-a` | from B, start the next update, which first makes `uboot_a` on the device | the image made on the device starts and is committed |
| | `h7-failed-a` | with B committed, write a broken `uboot_a` and arm it with `block --record 1f8e` | B starts, `misc` is repaired |
| | `h7-default-record` | with a broken `uboot_a` and blank reserves, remove the record with `block --record none` | after three failed starts of A, B starts |
| | `h7-both-zero` | with two good loaders, write `block --record 0000` | A starts |
| **H8** whole path | `h8-first-b`, `h8-synced-a`, `h8-second-b` | two updates from Home Assistant in a row: A to B, B to A, A to B | each step is committed, and the last build is a new one |
| | `h8-cut-at-arm`, `h8-cut-at-commit` | cut the power at the restart into a trial, and at the commit | the device returns to a stable state without help |
| **End** | `final` | after everything else, restart and probe | a stable guard, both slots successful, and each slot holds an image that ran and was committed in that slot during this session |

A build whose trial ended without a commit is refused until `opendot-uboot allow-retry`, so run this command before the same build is installed again, or install another build. `h5-trial-b` counts for H3 and H5. Every probe needs its own boot, except that `h2-baseline` and `h3-erased` may share one. For `h8-synced-a`, stop the controller when the guard says `stable a`, probe, and start it again; the job goes on. Restore the unit after H4, H6 and H7 before going on.

### When the port may be closed

All of this must hold on the unit that is to be closed, not on another one:

1. `tools/uboot-presealing.py check DIR` ends with `every check passed`.
2. The probe `final` was the last step. After it nothing wrote to `uboot_a`, `uboot_b` or `misc`. It proves that the image in A was committed in A and the image in B in B, on this unit and with this kernel.
3. The last loader was started at least 50 times, cold and warm, without a reset by the watchdog.
4. A system update and a loader update both worked from Home Assistant after the last change of either.
5. The backup of the unit has been read back and its hashes match.

If one point does not hold, leave the port accessible, or close it and accept that U-Boot can never be changed. In that case leave `CONFIG_MTD_UBI_OPENDOT_GUARD_UBOOT` off (`OPENDOT_UBOOT_UPDATES=0`, the default of the image build). The rest of OpenDot can still be updated over Wi-Fi.
