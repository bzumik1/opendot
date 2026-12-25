# Procedures for the USB session

The exact commands for steps 1 and 2 of the [session checklist](non-usb-update-plan.md#session-checklist), and the procedures for checks 0 to 6 of [Writes to NAND](buildroot.md#writes-to-nand). Check 7 has [its own procedure](usb-flasher-kit.md#check-7-the-volume-table).

**Status:** the tools ran on synthetic NAND in QEMU, never on an Echo. Every command below runs under the Echo lock, on the unit with USB, after the reviews and approvals that [CLAUDE.md](../CLAUDE.md#the-echos) asks for. This page is not an approval.

**A unit that comes from the factory** has no OpenDot, no SSH and no known hashes. For it [the USB session on a new unit](new-unit-session.md) replaces some of these steps.

**One session, one tool.** Use `transfer.py` and `opendot-flash` from this repository for the whole session. The [web flasher](web-flasher.md) keeps its own record of the session, so do not mix the two.

## Files of the session

Keep all files of the unit in one private folder outside every git repository, on the computer of the session:

```sh
umask 077
S=~/opendot-session
mkdir -p "$S"
T=tools/usb-flasher/transfer.py
C=tools/nand-checks/nand-dump-compare.py
```

Run the commands in a checkout of the commit from which the flasher was checked. On macOS write `shasum -a 256` in place of `sha256sum`.

| File | Size | SHA-256 |
|---|---|---|
| `uboot-phase4b-ram-bl2.img`, the RAM U-Boot as BL2 downloads it | 434,176 | `c7cf1a31305a6662a1c30c1c752e01e78ec150366d96b2ca7baef6a2ccaf832a` |
| `opendot-usb-flasher.itb`, the RAM flasher | 5,816,380 | `59be50812f25fd544dba6285282bda1526e2f37f0161559d820068514caf09dc` |

The first file holds `u-boot-phase3-ram-linux.bin` (430,096 bytes, `1703c46201365eae4e7abd45632fca7ec458efd85be5e56ea865448f7b2c2a21`) at offset 204. It was used in the December sessions ([audio.md](audio.md#session-a-cold-silent-start-reads-only)). **The image itself is missing**, see [below](#the-ram-u-boot-image-is-missing).

```sh
sha256sum uboot-phase4b-ram-bl2.img opendot-usb-flasher.itb
```

Both hashes must be those of the table. `fastboot` comes from Google's platform tools.

### The loader for BL2

BL2 takes the RAM U-Boot over its USB port `0e8d:2000`. The program that sends it is on the Mac of the bench, in `out-phase1/` of the project folder, outside every repository. It is not part of this repository, because adding it is Jakub's decision.

| Program | Size | SHA-256 |
|---|---|---|
| `send_bl2_ram.py` | 4,614 | `b9a332fcf6a5a98b2e57b727e205d962492bd7a52683bc72a2fd61c328d30222` |

```sh
python3 send_bl2_ram.py uboot-phase4b-ram-bl2.img
```

The image is its only argument. What follows was read from its code on 24 December 2026; nobody ran it for this page:

- It needs the Python package `pyserial`. The default `python3` of the Mac does not have it, the virtual environment of the firebreak checkout has version 3.5. Use the `python3` of that environment.
- It takes only a file that begins with the FIT magic and has at most 2 MiB. Then it prints `[bl2] ready: ...` and waits **35 s** for the port `0e8d:2000`.
- It loads the file to `0x200000` and compares the 16-bit XOR checksum.
- On success its last line is `[bl2] D5 accepted! Image running in RAM.`, with exit code 0. Without a port it ends with `TimeoutError: no 0e8d:2000 port appeared`.

The boot records speak of a "Phase 1 USB loader". That this is the same program follows from the name of its folder and from a research note on the Mac that calls it "the bench loader". No log shows it.

`./echo64 ramboot --board cannoli FIT` of echo64 is not a replacement without a test: it sends its own RAM U-Boot, and nobody has started this flasher with that one.

### The RAM U-Boot image is missing

State of 24 December 2026: nobody has found `uboot-phase4b-ram-bl2.img`. A time-limited search on the Mac and a search by size, name and hash in the worktrees, build outputs, backups and readable archives on HP had no result. On 25 December 2026 Jakub confirmed that they have no backup of it or of the folder `out-phase4b`. The session cannot start without it.

**The U-Boot inside it is safe.** The CI build of commit `096deb0` (PR #17) contains exactly `1703c462...`:

| GitHub artifact `opendot-u-boot-cannoli` | Commit | SHA-256 of the ZIP | Expires |
|---|---|---|---|
| 17238910933 | `096deb0b` | `6e11413aa2045209bb557271222ccdd02e1e2fcd34edf1942caa269a7fafbf51` | 1 January 2027 |
| 17241171917 | `ef0f94e5` | `d958963c807d017c14ab1ff682b37a309f706bf805c64e47012b5a17c17d39e3` | 1 January 2027 |

**The documented build makes it again, byte for byte.** On 24 December 2026 `tools/build-bootloader.sh` built commit `096deb0` on HP in a container with the package set of `bootloader/u-boot/Containerfile`, without a network and from local copies of the pinned sources: `u-boot-phase3-ram-linux.bin` has 430,096 bytes and `1703c462...`. As a control, commit `3ddc0bc` gave the 424,464 bytes and `a4d4974f...` of the [first bench run](mainline-uboot.md). So the binary does not depend on the artifacts, which expire.

**The wrapper cannot be made again from this repository.** These facts are recorded: the file begins with the FIT magic, the U-Boot starts at offset 204, and the whole has 434,176 bytes, so 3,876 bytes follow the U-Boot. These are not:

- the nodes and properties, their order and values, among them the load address, the `anti-rollback-version` and any hash, description or timestamp;
- the content of the 3,876 bytes and the rule for the padding. The two known images do not show it: 430,080 bytes for a U-Boot of 424,464 leaves 5,616 bytes around it, 434,176 for 430,096 leaves 4,080;
- the program that packed it, and its version.

The [FIT container for the NAND](mainline-uboot.md#35-the-bl2-fit-container) is a different file, and the RAM U-Boot packed that way is not this image.

**Do not use another image in its place.** No other RAM U-Boot than the ones in the records has been started on an Echo, and a wrong `anti-rollback-version` in a FIT can make BL2 burn an eFuse when it loads from NAND; whether the USB path does the same is not known. Which image may replace this one is a decision for Jakub and the risk review. What would settle it, in this order:

1. The file itself, with the hash of the table: in `out-phase1/` and its neighbours on the Mac, or in a backup of the Mac.
2. The script or the `.its` that packed it. It counts only when it turns the U-Boot above into exactly `c7cf1a31...`.
3. A new image, with its own review and its own first start on the bench unit.

## Step 1: start the RAM flasher

Do this **twice from a cold start** (gate A2 of the [safety audit](ota-safety-audit.md#7-pre-sealing-gate-checklist)). The first start ends without attaching UBI. The second one goes on with step 2.

1. Remove the power of the Echo for at least 10 s. Unplug every other USB serial device.
2. Compare the hashes of [the loader](#the-loader-for-bl2) and of its image, and check that this `python3` has `pyserial`. Then start the loader, so that it already waits, and go on only when it has printed `[bl2] ready`:

   ```sh
   shasum -a 256 send_bl2_ram.py uboot-phase4b-ram-bl2.img
   python3 -c 'import serial; print(serial.VERSION)'
   python3 send_bl2_ram.py uboot-phase4b-ram-bl2.img; echo "exit $?"
   ```

3. **Connect the power within 25 s.** The loader waits only 35 s, and the window of BL2 opens about 5 s after power-on and stays for only 0.6 s. If the time has run out, remove the power, wait 10 s and start the loader again. Required at the end: `[bl2] D5 accepted! Image running in RAM.` and `exit 0`. On a Mac allow the new accessory when macOS asks. If the loader has sent nothing, cut the power and begin again at 1: the Echo has then started from its NAND. On a unit that already runs OpenDot this changes nothing that matters here. On a new unit it is an [unplanned start](new-unit-session.md#an-unplanned-start-from-the-nand), with a rule of its own.
4. The RAM U-Boot appears as `18d1:4ee0`. Look before you start anything:

   ```sh
   fastboot devices
   fastboot getvar product
   fastboot getvar opendot-build
   fastboot getvar opendot-el
   fastboot getvar max-download-size
   ```

   | Name | Value |
   |---|---|
   | one device only | `opendot-phase3` |
   | `product` | `cannoli` |
   | `opendot-build` | begins with `phase3-ram-linux` |
   | `opendot-el` | `3` |
   | `max-download-size` | `0x01000000`, more than the flasher needs |

   Anything else: stop and cut the power. Send no `flash`, `erase` or `oem` command. `oem board:ab-dryrun`, `nand-probe` and `ubi-attach` attach or probe the NAND, and this must not happen before the dump.
5. Start the flasher. Compare the hash of the file once more in the same command:

   ```sh
   echo "59be50812f25fd544dba6285282bda1526e2f37f0161559d820068514caf09dc  opendot-usb-flasher.itb" | sha256sum -c - &&
     fastboot boot opendot-usb-flasher.itb
   ```

6. The Echo comes back as the serial device `0525:a4a7`. Open it with a terminal program, for example `screen /dev/cu.usbmodem101` on a Mac or `screen /dev/ttyACM0` on Linux, and press Enter for a prompt:

   ```sh
   dmesg | grep deadman
   cat /sys/class/mtd/mtd*/flags
   ls /sys/class/ubi
   ```

   Required: `no deadman, the watchdog is fed until a reset`; `0x0` seven times and then `0x400`; and no `ubi0`, because UBI is not attached. Otherwise stop.
7. Close the terminal program (`screen`: Ctrl-A, then K), because it would take part of the answers. Then on the computer:

   ```sh
   python3 $T check
   ```

   It must name the eight partitions, `UBI detached`, `opendot-flash is the one of this checkout`, and end with `VERIFIED 1 MiB of random data both ways`. Note the two speeds: the dump is about 570 MB.
8. **After the first start only:** open the terminal again, `sync`, then `reboot -f`, and remove the power for 10 s when the port has gone. Begin again at 2.

## Step 2: backup

Still in the second start, and **UBI has not been attached since power-on**.

1. **The raw dump.**

   ```sh
   python3 $T dump "$S/dump"
   ```

   Go on only when it has printed `VERIFIED` for `mtd0` to `mtd7`. `UNSTABLE` or exit code 3 is a stop. The Echo has then read everything twice, and both readings are the same. If the connection breaks, run the same command again.
2. **The unit.** The fingerprint from the dump must be the one that was read over SSH [before soldering](non-usb-update-plan.md#before-soldering):

   ```sh
   python3 $C fingerprint "$S/dump"
   ```

   Another value means another Echo: stop, before anything is attached. A unit without an earlier value goes through [`identify`](new-unit-session.md#1-identify-the-unit) first. The value identifies the unit. Never commit or post it.
3. **Attach.** In the terminal on the Echo, with the fingerprint from 2:

   ```sh
   opendot-flash attach UNIT_SHA256
   opendot-flash status
   ```

   Required: `ro_mode 0`, the known number of bad blocks, `upd_marker 0 corrupted 0` for all 17 volumes, the expected `unit`, and a `cache:` line with a record. `no valid record` is normal only for a unit that never had OpenDot; note what it says. From this moment the raw NAND may differ from the dump: UBI may move and erase blocks by itself.
4. **The loaders and `misc`**, still on the Echo. A [new unit](new-unit-session.md#2-save-the-volumes) skips `bench save`, `get /run/bench` and the check of `$S/bench` in step 6, because it has no known loaders to compare with; the copies of `uboot_*` from step 5 are enough:

   ```sh
   opendot-flash bench save /run/bench
   ```

   Note the SHA-256 of `SHA256SUMS` that it prints. Close the terminal.
5. **The volumes**, on the computer:

   ```sh
   python3 $T get /run/bench "$S/bench"
   python3 $T save "$S/volumes"
   ```

   `save` only reads. It fetches `boot_a`, `boot_b`, `system_a`, `system_b`, `cache`, `uboot_a` and `uboot_b` as whole volumes, about 300 MB, and the Echo hashes each one a second time. It must print `VERIFIED` for all seven. If it is interrupted, run the same command again; after a restart of the Echo it wants a new folder.
6. **Compare the files with the dump.** They were read in two different ways, the dump without UBI and the volumes through it:

   ```sh
   python3 $C volumes "$S/dump" "$S/volumes"
   (cd "$S/dump" && sha256sum -c SHA256SUMS)
   (cd "$S/volumes" && sha256sum -c SHA256SUMS)
   (cd "$S/bench" && grep -v idme_nand SHA256SUMS | sha256sum -c -)
   ```

   The seven volumes must be `SAME` and every line `OK`. Compare `boot_*`, `system_*` and `uboot_*` with the known hashes too; those of the images cover only the first part of a volume ([recovery limits](recovery-limits.md)).
7. **A copy on a second disk**, checked there:

   ```sh
   cp -R "$S" /Volumes/SECOND_DISK/opendot-session
   (cd /Volumes/SECOND_DISK/opendot-session/dump && sha256sum -c SHA256SUMS)
   (cd /Volumes/SECOND_DISK/opendot-session/volumes && sha256sum -c SHA256SUMS)
   ```

   Encrypt that disk. The dump holds the Wi-Fi password, the keys and the serial number of the unit.
8. **The records for the way back.** Only now do `OLD_A` and `OLD_B` exist: they are `system_a.bin` and `system_b.bin` of `$S/volumes`. Make the [slot records](usb-flasher-kit.md#slot-records) with them.

Step 3 follows in the same start of the flasher. To stop here instead, `opendot-flash detach` and then the cold start of the [plan](non-usb-update-plan.md#session-checklist).

### What the backup can restore

| Content | File | Way back |
|---|---|---|
| `boot_*`, `system_*`, `cache` | `volumes/NAME.bin` | `transfer.py put`, then `opendot-flash rollback NAME /run/kit/NAME.bin SHA256` in the order that `rollback begin` prints |
| `uboot_*` | `bench/uboot_a`, `bench/uboot_b` | the same `rollback` |
| `misc` | `bench/` | `opendot-flash bench restore` |
| `userdata/opendot` | the tar of step 3 | `rollback userdata` |
| everything else | `dump/` | **none.** The dump proves what was there. No tool writes `tee*`, `idme_nand`, `persist`, `scp_*`, `mcupm_*`, the volume table or `mtd0` to `mtd6` |

### Practise one restore

Gate B2. This belongs **into step 4 of the plan**: after the new `system_b` and `boot_b` were written and read back, and before `cache` is prepared. Earlier it would show nothing: while slot B still holds the saved files, `opendot-flash` finds the same content, says `already holds this file, not written again` and writes nothing.

```sh
python3 $T put "$S/volumes/system_b.bin"
python3 $T put "$S/volumes/boot_b.bin"
```

```sh
opendot-flash write system_b /run/kit/system_b.bin SHA256
opendot-flash write boot_b /run/kit/boot_b.bin SHA256
```

- Required, for both volumes: a line that begins with `writing`, and then `VERIFIED` with the size of the whole volume. **`already holds this file` is not a practised restore.** Note the hashes: they must be those of `$S/volumes/SHA256SUMS`.
- `write` refuses the slot that the record in `cache` names as active. The plan expects this to be A. If `status` shows B, stop: the order of the plan does not fit this unit.
- The system volume is a [large file for `put`](usb-flasher-kit.md#large-files-to-the-echo): note how long it takes, because the whole way back needs two of them.
- `opendot-flash detach`, `sync`, `reboot -f`, and remove the power for 10 s. Both slots and `cache` hold what they held before the session, and the unit must start cold into slot A as before.
- That start shows nothing about slot B. If the record from step 2 marks B as bootable and slot B started before the session, start it too, with the reboot helper and `try-b` as in step 5 of the plan. `/chosen/opendot,slot` must be `b`. Then run `reboot`; it must come back in A. The old system has no 900 s limit: once `/run/opendot/reachable` exists, it stays in B until a restart. Without that file it resets by itself at about 320 s. If the record does not allow this start, write down that the restored slot was read back but not started.
- Then start the flasher again, write the new `system_b` and `boot_b` once more, and go on with step 4.

## Checks 0 to 6

### Conditions

- The unit has USB, and step 1 worked twice in this session.
- **Checks 0 to 3 are part of the plan's steps 1 to 13**, each at the step that it names, and their dumps are taken there. The dump of check 1 above all: directly after step 10, before the installed system writes anything in step 12. Later it could hide that the installed system moved a loader or the volume table.
- **Checks 4 and 5 come after step 13.** Both slots then hold a release build that has started from cold and was committed, and `cache` has two equal records with both slots bootable. Whatever a check does to the running slot, the other one starts.
- The guard is the one that will stay on the unit. Check 4 to 6 again after any change of the kernel, the guard or the installer.
- `$S/dump` and `$S/volumes` are the backup of step 2. Checks 4 to 6 need a **new** starting dump as well, because both slots have changed since. It is made in check 3.
- `nand-check` was built with `tools/nand-checks/build.sh out/nand-checks`, and its SHA-256 was noted.

`ssh root@ECHO` means the pinned connection of the unit. `nand-check` runs from RAM and has to be copied after every start:

```sh
ssh root@ECHO 'umask 077; cat > /run/nand-check && chmod 700 /run/nand-check && sha256sum /run/nand-check' < out/nand-checks/nand-check
```

Compare the hash. Every command of it except `list` refuses unless the guard of the kernel is there. **That refusal is the safety of checks 4 and 5:** only the guard makes a forced move of `uboot_b` or of the volume table harmless. Never run such a request with another tool.

After check 1, and before and after each later check:

```sh
ssh root@ECHO 'cat /sys/class/ubi/opendot_guard /sys/class/ubi/ubi0/ro_mode /sys/class/ubi/ubi0/bad_peb_count; cat /sys/class/ubi/ubi0_*/upd_marker /sys/class/ubi/ubi0_*/corrupted | sort | uniq -c; dmesg | grep -iE "ubi|nand" | grep -iE "error|warn|fail|corrupt" | grep -vE "corrupted PEBs: 0$" | tail -20'
```

Required: the guard text of a committed boot (`cache boot_X system_X`, X the slot that does not run), `ro_mode` 0, the bad block count of the backup, 34 times 0, and no line of the last command. UBI prints `corrupted PEBs: 0` at every healthy attach, so that line is left out. Look at the output once after the first cold start of check 1. Any other line that a healthy start prints too is written down then, with the reason why it is harmless, and not ignored later.

**A dump between the checks** always goes like this: `sync` and cut the power for 10 s, start the flasher as in step 1, and `transfer.py dump` into a new folder **without** `opendot-flash attach`. Then a cold start. A dump makes no change, so none of these starts disturbs a check.

### Check 0: USB works

Steps 1 and 2 above, and the [practised restore](#practise-one-restore) in step 4 of the plan. It passes with two cold starts of the flasher, a verified dump, seven volumes that are the same in the dump, and one system and boot volume that were really written back and read back, after which the unit started.

### Check 1: install and start

Steps 4 to 10 of the plan. After the last write from the flasher start cold and look at the state as above, remove the power for 10 s, start again and look once more. Then, **before step 12**, take the dump `$S/dump-1` and compare it with the backup:

```sh
python3 $C compare "$S/dump" "$S/dump-1" --flashed uboot_a,uboot_b,table --changed boot_a,system_a,boot_b,system_b,cache,userdata
```

`opendot-flash` writes with `ubiupdatevol`, which rewrites both blocks of the volume table. So **only here** the table and the two loaders may have moved: `--flashed` reports them and still requires two equal copies of the table. Everything else that is protected must be as in the backup, its place included. Only the last comparison of check 6, which goes back to the same backup, uses `--flashed` again.

**The flasher has no write guard.** So UBI itself may move a block of `tee*`, `scp_*`, `persist` or another protected volume while the flasher is attached, for example after a bit error. The comparison then fails for that block with a new `PEB` and `sequence number`, but without `contents`. That is not a fault of the installed system, but it is still a stop: whether BL2 finds the block in its new place is not known. Keep USB connected and take the output to Jakub and `risk-reviewer`.

### Check 2: a record in `cache`

Step 12 of the plan writes and commits records from the installed system. After the commit remove the power for 10 s. After the start `/chosen` must name the committed slot, the new sequence number and the reason `normal`:

```sh
ssh root@ECHO 'cd /proc/device-tree/chosen; for p in opendot,slot opendot,boot-reason; do tr -d "\0" < $p; echo; done; hexdump -C opendot,record-seq'
```

### Check 3: the inactive slot

Steps 12 and 13 of the plan write both slots over Wi-Fi, one after the other, and start each from cold. The installer reads back what it wrote. When both have started, take **the starting dump** for checks 4 to 6, `$S/dump-3`, and compare it:

```sh
python3 $C compare "$S/dump-1" "$S/dump-3" --same userdata --changed boot_a,system_a,boot_b,system_b,cache
```

These were the first writes of the installed system, so from here on nothing that is protected may move, the volume table included.

### Check 4: forced moves

R is the running slot, I the other one. Look at the blocks, then take one block in the middle of each volume:

```sh
ssh root@ECHO /run/nand-check list
ssh root@ECHO /run/nand-check move boot_I 3
ssh root@ECHO /run/nand-check move system_I 5
ssh root@ECHO /run/nand-check move boot_R 3
ssh root@ECHO /run/nand-check move system_R 5
ssh root@ECHO /run/nand-check move userdata 100
```

Each must print `MOVED` with two different block numbers. For `userdata` the answer `CHANGED` is not a pass: UBIFS wrote there in the same moment, so take another block. If the block is not mapped, take one that `list userdata` shows.

Then the blocks that must stay:

```sh
ssh root@ECHO /run/nand-check stay uboot_b 0
ssh root@ECHO /run/nand-check stay table 0
ssh root@ECHO /run/nand-check stay table 1
```

Each must print `STAYED`, after a wait of 10 s. The program sees only that nothing moved, not that UBI worked on the request. That the request works is shown by the `move` commands just before. **If one of them moved, stop:** the guard does not do what this whole design depends on. Do not cut the power. Both the moved block and its new copy are sound at that moment, and BL2 finds a moved table or loader only if it reads the headers correctly, which nobody has shown. Leave the unit on, take it to Jakub and the reviewer, and keep the loader for USB ready before the next start.

A cold start of each slot, then the dump `$S/dump-4`:

```sh
python3 $C compare "$S/dump-3" "$S/dump-4" --same boot_a,system_a,boot_b,system_b,userdata --changed cache
```

It passes with `PASS`. The moved blocks are in its list.

If userdata is writable in this build, UBIFS changes `userdata` at every start. Then name it under `--changed` and compare the files of `/data` instead, as [writable-userdata.md](writable-userdata.md) describes.

### Check 5: a refused volume update and three power cuts

`nand-check` knows the guard only by its text, and an older guard with the same text may still accept the request. So before anything else, compare the kernel in `boot_*` with the release: its commit must be the one whose guard refuses every volume update ([ota-ebch-hardening.md](ota-ebch-hardening.md)), and it goes into the record of this check.

**First the refusal**, on the slot that does not run:

```sh
ssh root@ECHO /run/nand-check refused system_I
```

It asks for a volume update as `ubiupdatevol` does. It must print that the kernel answered `EPERM`, that `upd_marker` is 0 and that both blocks of the volume table are unchanged. **Do not use `ubiupdatevol` itself:** should the guard fail, it would write on, and this program stops after the first answer. But the damage would already be there: an accepted request wipes the volume and rewrites both blocks of the volume table. The program then prints `DANGER`. Leave the power on and ask for help as in check 4, because the table has moved and the volume of slot I has to be restored.

**Then the cuts.** Always: USB connected, the loader and its image at hand but **not running**, because a loader that waits would catch the next start and put the RAM U-Boot in place of the slot, the record in `cache` with both slots bootable, and one hand on the plug. After each cut leave the power off for 10 s, start cold, and look at the state as above. Then take a dump, `$S/cut-1` and so on, and compare it as below.

| Cut | Signal | Window |
|---|---|---|
| (i) in the middle of an update | [`tools/ota-cut-signal.sh`](../tools/ota-cut-signal.sh), step 16 of the plan | while the inactive slot is written, minutes |
| (ii) during a `cache` write | `ssh root@ECHO /run/nand-check cut-cache 5` | 5 s at most |
| (iii) during a forced move of a block of the running slot | `ssh root@ECHO /run/nand-check cut-move 20` | until the blocks of the slot are used up, 20 s at most |

Cut only after `CUT NOW` and before `TOO LATE`. A line after `TOO LATE` can look like progress, but the window is over: let the command end and run it again. Before the first cut of kinds (ii) and (iii) let the command run to its end once. It checks its own result and must print `PASS`.

- **(ii)** writes the record that is already there again and again, one copy at a time, so either copy, old or new, is right after a cut. It is not the write of an update, but the same kernel call with the same length. A real update writes `cache` twice for a fraction of a second, which nobody can hit by hand.
- **(iii)** asks UBI to move the blocks of the running system one after the other. UBI writes the new copy, and only then erases the old one.
- **Nobody can see where in a write the cut fell.** `cut-cache` prints the share of the time in which a write was running, P. It makes at most 400 writes in the time given, so a shorter time gives a higher share. With n cuts the chance that at least one fell inside a write is 1 − (1 − P)^n: at 2 %, the share in the lab with 5 s, five cuts give only 10 %, at 20 % they give 67 %. The erase of the old block comes after the write and is not in the share. The NAND of the Echo is slower than the lab, so its share is unknown until the complete run. `cut-move` prints only the blocks it queued and moved, because the kernel does the copying, one block right after the other.
- Make at least five cuts of each kind (ii) and (iii), and write P and the number of cuts down. This is a sample. It proves neither that a cut hit a write nor that every point was hit. The labs cover the points one by one, on synthetic NAND.
- Each run costs up to 400 erase cycles, spread over the free blocks, for (ii), and one for each block of the slot for (iii).

After a cut of kind (ii) or (iii) the same slot must start, with the reason `normal` and the same sequence number. After kind (i) the slot that was running starts, and the interrupted one is marked not bootable. Finish one update before the next cut of kind (i).

**Way back:** if the unit starts the other slot or does not start, do not repeat anything. Start the flasher, take a dump before `attach`, and only then `rollback begin`.

After every cut of kind (ii) or (iii), here the first. The dump after the last one is `$S/dump-5`:

```sh
python3 $C compare "$S/dump-4" "$S/cut-1" --same boot_a,system_a,boot_b,system_b,userdata,cache
```

After a cut of kind (i) name `boot_I,system_I,cache` under `--changed`, also in all later comparisons with `$S/dump-4`.

Gate C1 asks for a dump after **each** cut. Each dump is about 570 MB, so provide the space. A protected block that was written keeps its new sequence number, so a later dump would still show it, but not which cut did it.

### Check 6: the comparison

This is the `compare` after each of checks 1, 3, 4 and 5 and after each cut. It works from the raw NAND and does not trust the kernel under test. At the end compare the starting dump with the last one, over all checks:

```sh
python3 $C compare "$S/dump-3" "$S/dump-5" --same boot_a,system_a,boot_b,system_b,userdata --changed cache
```

With an update after `$S/dump-3`, as for cut (i), name the volumes of that slot under `--changed`.

It passes only with `PASS`. The protected volumes and the volume table must then be in the same blocks, with the same contents, erase counters and sequence numbers, and both copies of the table equal. **Any difference in them is a stop**, also when the unit starts normally.

Then compare the last dump with the backup of step 2, with the same options as in check 1. It shows that `tee*`, `scp_*`, `mcupm_*`, `idme_nand`, `persist` and `misc` are untouched over the whole session:

```sh
python3 $C compare "$S/dump" "$S/dump-5" --flashed uboot_a,uboot_b,table --changed boot_a,system_a,boot_b,system_b,cache,userdata
```

Do this before H4 to H7 and before check 7, which write raw blocks of `misc`, the loaders and the table on purpose.

## If a check cannot be done

Nothing on this page may be skipped as a risk that someone accepts. The port stays open, and no update is installed over Wi-Fi on a unit without USB ([before closing the case](non-usb-update-plan.md#before-closing-the-case)).
