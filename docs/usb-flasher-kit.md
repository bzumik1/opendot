# The USB flasher kit

Tools for the one USB session of [non-usb-update-plan.md](non-usb-update-plan.md), Option B. They build a Linux that starts from RAM and can write the UBI volumes, write only in the order of the plan, make the raw blocks for the hardware checks H1 to H8 of [uboot-wifi-ota.md](uboot-wifi-ota.md#hardware-checks-before-the-port-is-closed), and check the whole session in QEMU beforehand.

**Nothing here has run on an Echo.** The session itself still needs everything listed in the plan under "Before soldering".

## Parts

| File | Purpose |
|---|---|
| `tools/verify-option-b-kit.sh` | builds the kit on request and runs every check below |
| `tools/usb-flasher/build.sh` | makes the flasher FIT with `tools/make-ram-linux-fit.sh --deadman 0` |
| `tools/usb-flasher/make-flasher-dtb.sh` | removes `read-only` from `ubi0` and nothing else |
| `tools/usb-flasher/opendot-flash.sh` | the only program that writes in the flasher, `/usr/sbin/opendot-flash` |
| `tools/usb-flasher/reboot_arg.c` | static ARM64 program that restarts into `try-a`, `try-b` or `bootloader` |
| `tools/usb-flasher/make_record.py` | writes slot records with build ids on the workstation |
| `tools/usb-flasher/check_uboot.py` | checks on the workstation that every configuration of a U-Boot container declares `anti-rollback-version` 2, its hashes and its slot stamp; with `--pair` also that two containers are one build and name `linux` as their `os`, as a new release must |
| `tools/usb-flasher/check_fit.py` | checks a finished FIT byte by byte |
| `tools/usb-flasher/transfer.py` | moves files between the computer and the RAM of the flasher, fetches the raw NAND dump and saves the volumes that a rollback needs, see [Transfer](#transfer) |
| `tools/usb-flasher/scan.py` | looks for binaries, addresses, serial numbers, keys and tokens in the kit's files |
| `tools/usb-flasher/test-offline.sh` | the tests that need no Buildroot output; `.github/workflows/usb-flasher.yml` runs them |
| `tools/usb-flasher/lab/` | QEMU guests, fixtures and the lab kernel configuration |
| `tools/nand-checks/` | not part of the flasher: the program for the forced moves and the power cuts on the installed system, and the comparison of two raw dumps, see [its page](../tools/nand-checks/README.md) and the [procedures of the session](usb-session-procedures.md) |

`make_record.py` and `opendot-flash.sh` implement the record format of `bootctl/src/record.rs` again, because the flasher has no Rust program and the encoder has no command. The tests compare both with the golden record there and with U-Boot's own reader.

## Build and check

The kit needs a finished Buildroot output **without** the slot write guard, and `build.sh` refuses a kernel with it. The installed kernel of this repository always has the guard, and `build.sh` does not take the [kernel of the installer system](buildroot.md#the-kernel-of-the-installer-system) yet, so the kernel comes from another commit: **`6d320f7`**, the last commit of the flasher branch before it was merged. Its Buildroot files have no guard at all and are the same as in `408cd84`, the commit that earlier texts name. The flasher itself, its scripts and its checks come from the present tree.

```sh
git worktree add ../opendot-flasher-kernel 6d320f7
(cd ../opendot-flasher-kernel && tools/build-image.sh)
K=../opendot-flasher-kernel/out
tools/verify-option-b-kit.sh --build "$K/build" out/kit "$K/dl/linux/linux-6.12.120.tar.xz"
```

This kernel only ever runs from RAM. Do not install an image of that commit. Record the commit and the SHA-256 of the FIT that passed in the [plan](non-usb-update-plan.md#before-soldering).

Without `--build` it checks the kit that is already in `out/kit`. The dry run on the synthetic NAND takes longest, and it can be split where a build lock may be held only for a limited time:

```sh
tools/verify-option-b-kit.sh --build --part kit BUILDROOT_OUTPUT KIT_DIR LINUX_TARBALL
tools/verify-option-b-kit.sh --part nand --seconds 1200 BUILDROOT_OUTPUT KIT_DIR LINUX_TARBALL
```

`--part nand --seconds N` starts no phase that is unlikely to end within N seconds, judged by the time it took before, and exits with 75. In a new `KIT_DIR` no times are known yet, so a phase can then run about ten minutes past N; under a hard time limit choose N that much lower the first time. Every call runs at least one phase, however small N is. The slowest one, `raw_add`, took 556 and 676 s in two runs, because each raw command reads 2027 block headers under emulation. All phases together take about an hour, and the offline tests and, the first time, the lab kernel come on top of N. The next call goes on after the last phase that passed, also after a call that was killed. It starts over if the lab kernel, the tools in the FIT, a fixture or the lab itself changed. Both parts must pass for the same FIT; they print its SHA-256.

Docker is needed; the checks run without network in an image made from `tools/usb-flasher/Dockerfile`. On a machine shared with other builds, start it under that machine's build lock. The results stay in `out/`, which git ignores.

The flasher is reproducible: the same Buildroot output and sources give the same FIT. Any change to `opendot-flash.sh` changes it, so note the SHA-256 of the file that passed and take exactly that file to the session.

What the script checks:

1. **Files in git.** No binaries, MAC addresses, private IPv4 addresses, serial numbers, keys or tokens in the kit; no tracked images; `out/kit` is ignored.
2. **Scripts.** `shellcheck -S warning`, and BusyBox `ash` parses what runs in the flasher.
3. **`reboot_arg`.** A new build gives the same bytes. It is a static ARM64 program without interpreter, dynamic section or a segment that is both writable and executable.
4. **The FIT.** Its hashes, the kernel of the build without the guard, the device tree with `ubi0` as the only writable partition, no deadman, and exactly the expected files with their modes and contents. Altered kits are rejected: missing, added or changed tools, a deadman, `ubi0` read-only, another partition writable, another device tree or kernel, a damaged FIT, and a guarded kernel.
5. **U-Boot containers.** `check_uboot.py` accepts a good container and refuses seventeen bad ones: version 1, 3 or 258, no version, a version only in the image or in the wrong place, two different versions in one configuration, a second configuration with another version or none, a wrong hash, and damaged or cut files. The same files go through `opendot-flash` in the dry run. For stamped containers both programs must also refuse a wrong hash, a stamp without a slot, sequence or valid label, with a wrong id, outside the loader or present twice, a second image or configuration, a node or property twice, a version outside `conf-1`, loader data outside the FIT, a hash other than sha256, sha1 or crc32, a loader without its entry branch or ARM64 header, and pairs with swapped halves or of different builds. These are the rules of `7e1c3c5:bootctl/src/uboot_fit.rs` except the order of the nodes and the public keys; run `opendot-uboot describe` on both files as well. `check_uboot.py` also refuses a node with a unit address, such as `conf-1@1`, which `fdtget` would take for `conf-1`, and a container of more than 32 nodes. With `--pair` it refuses a pair that names another `os` than `linux`; each file alone still passes, and `opendot-flash` does not look at `os`, so an installed loader can be written back. `test_opendot_flash.py` runs these checks of `opendot-flash` under BusyBox with only the commands of the flasher.
6. **Slot records.** Layout, build ids and refusals, and the values that U-Boot's code reads from them.
7. **The flasher in QEMU.** The real kernel and initramfs start, say `no deadman` and still run after 60 s. Every tool runs on that kernel. `reboot_arg` refuses seven wrong calls, reports a restart that the kernel refuses, and restarts with each of its three words.
8. **The session on a synthetic NAND**, described below.

## The dry run

The same initramfs runs on a lab kernel with `bootctl-ubi/lab/synthnand.c`, which keeps the NAND in memory between virtual machines and can cut the power at a chosen flash operation. It has the 8 MTD partitions and 17 volumes of the Echo. Each phase below is a new start of QEMU on the NAND that the previous one left. Only `rollback_again` starts from a copy made after `rollback_cut`, so that both branches of the way back run.

| Phase | Steps of the plan | Content |
|---|---|---|
| `prepare` | | an attach that finds a wrong volume table fails and detaches; the state of the bench unit: old U-Boot twice, the same old FIT twice, two old systems, record 7 for slot A |
| `provision_early` | 3 | a power cut while the first backup is written to `userdata` |
| `provision_late` | 3 | no backup is there yet and `userdata/opendot` is unchanged; then a power cut after the first new file |
| `slot_b` | 2, 3, 4 | refusals: another or an unconfirmed unit, seventeen bad U-Boot containers and an unpacked one, wrong files for `boot_*` and `system_*`, speaker arguments, another backup; `provision` twice, each time with the backup from before the first cut; `system_b` and `boot_b`; `cache` emptied, `upd_marker` 0, record 8 |
| `cut_cache` | 6 | a power cut between emptying `cache` and the new record |
| `record_b` | 6 | after the cut slot A is complete and U-Boot starts it; then record 9 |
| `forward_a` | 7 | `system_a`, `boot_a`, record 10 |
| `uboot_first` | 9 | `uboot_a` alone |
| `uboot_cut` | 10 | a power cut inside `uboot_b` |
| `uboot_second` | 10 | while `uboot_b` is torn, a change of `uboot_a` is refused; with a damaged `uboot_a` too it can be written again; then `uboot_b` |
| `pair_cut` | 9 | 24 wrong pairs are refused; then a power cut after `uboot_a` was read back and before anything of `uboot_b` was written |
| `pair_undo` | way back | the volumes hold a new `uboot_a` and an old `uboot_b`: `rollback begin` accepts that and both old loaders come back |
| `pair_again`, `pair_torn` | 9 | the same cut again; `write-pair` goes on with `uboot_b`, does not write `uboot_a` again, and is cut inside `uboot_b` |
| `pair_back` | way back | with a torn `uboot_b` the order is `uboot_b`, `uboot_a`; an old pair without stamps comes back |
| `pair_write` | 9, way back | a whole pair, the same pair again, a second pair over it, and back to the first stamped pair |
| `bench_save` | H4 to H7 | the state to come back to is saved; damaged copies and those of another unit are refused |
| `raw_add` | H4 | a newer `misc` block behind the old one, then one in front of it; eight wrong blocks are refused |
| `raw_copy` | H4 | a newer blank `misc` in front; `misc` and a block of `uboot_b` with the copy flag |
| `raw_break` | H6 | `uboot_b` broken on purpose and armed; then a power cut while the `misc` block is written |
| `raw_restore` | H7 | restored after that cut; a failed erase of the `misc` block, after which nothing is written; a write error in `misc` restored; `misc` without a record |
| `raw_first` | H7 | with slot B committed, `uboot_a` broken and armed; a record with two empty slots |
| `raw_table` | [check 7](#check-7-the-volume-table) | for each of the two blocks of the volume table a newer whole copy and a newer torn one, in front and behind; the next attach keeps the whole newer copy and drops the torn one; `table drop` brings the old copy back before an attach, once from a whole copy and once from a torn one; a write error in the header and one in the data, `table drop` after each; a newer copy with other data is refused; refused while UBI is attached, on another unit, on a third copy, without a second copy, with a loader slot that is not marked successful and in a rollback |
| `rollback_cut` | way back | containers with another `anti-rollback-version` or none are refused here too; every other volume is refused before `uboot_a`; a damaged `uboot_a` blocks `uboot_b`; a power cut inside `boot_a` |
| `rollback_cache` | way back | begun again, up to a power cut between emptying `cache` and the record for slot A |
| `rollback_swap` | way back | U-Boot now starts slot A, so slot B comes first with its own record; a power cut while `userdata/opendot` is restored |
| `rollback_end` | way back | the first backup is still there; begun again, to the end; every volume and file is as before; then the whole way back once more without a stored backup |
| `no_files` | 3 | on a unit without `userdata/opendot`: a power cut after the first new file |
| `no_files_end` | 3, way back | the first backup says that there was no directory; the way back removes it again |
| `rollback_again` | way back | from the copy: the whole way back from the start with slot A first; another tar for `userdata` is refused; every volume and file is as before |
| `factory_prepare` | new unit | a factory-new unit with other contents in all volumes; `access` and `access check` refuse a `userdata` that was never formatted; the save of all seven volumes with its `SHA256SUMS` |
| `factory_access_cut` | new unit | `access` without the confirmed unit, with a foreign file and without a folder is refused; `access check` is refused without the confirmed unit and passes with it; a power cut before it reaches the flash |
| `factory_access_late` | new unit | the access files are there whole or not at all; a power cut in the sixth write |
| `factory_forward` | new unit | the access files, the first files, both slots, `cache` and the loader pair; `access undo` is refused while `userdata/opendot` is there; `access check` is refused with the access files and with `userdata/opendot` |
| `factory_back_cut` | new unit, way back | the list of another unit, a loader with another version and steps out of order are refused; `system_b` and `boot_b`; a power cut inside `system_a` |
| `factory_loader_b` | new unit, way back | begun again; a power cut inside `uboot_b` |
| `factory_loader_a` | new unit, way back | begun again with a torn `uboot_b`; a power cut inside `uboot_a` |
| `factory_back` | new unit, way back | with a torn `uboot_a` that loader comes first; the rest of the way back; a power cut in `access undo` |
| `factory_undo` | new unit, way back | the cut left the renamed folder, and one file is taken out of it; `access undo` again, to the end; all seven volumes and every file are as on the new unit |

After each command the lab reads the log of the synthetic NAND and compares which volumes were written or erased with what the step allows. During a refused command the flash must not change at all, apart from `attach`, see below. After each change of `cache`, U-Boot's own decision code gets the two copies and must choose the expected slot, also for `try-a` and `try-b`.

### What QEMU does not show

- The real SPI-NAND, its driver and bad blocks, the MT8519, BL2, the RAM U-Boot, the USB serial shell and the hardware watchdog.
- The flasher's own kernel writing NAND. It cannot run the synthetic NAND, so the writes are tested on the lab kernel with the same user programs.
- The new system starting, the write guard and the OTA steps 11 to 17. The labs in `tools/ubi-guard-qemu`, `tools/userdata-guard-qemu`, `tools/ota-ebch-qemu` and [ota-rounds.md](ota-rounds.md) test these.
- What BL2 does with a volume table that a power cut left half written. [Check 7](#check-7-the-volume-table) is the way to find out.

## opendot-flash

```text
opendot-flash attach [UNIT_SHA256]
opendot-flash status
opendot-flash write VOLUME FILE SHA256
opendot-flash verify VOLUME BYTES SHA256
opendot-flash write-pair UBOOT_A_FIT SHA256 UBOOT_B_FIT SHA256
opendot-flash verify-pair UBOOT_A_FIT SHA256 UBOOT_B_FIT SHA256
opendot-flash access ACCESS_DIR
opendot-flash access check
opendot-flash access undo ACCESS_DIR
opendot-flash provision STAGE_DIR BACKUP_TAR
opendot-flash baseline NEW_BACKUP_TAR
opendot-flash rollback begin
opendot-flash rollback VOLUME FILE SHA256
opendot-flash rollback userdata BACKUP_TAR SHA256
opendot-flash rollback factory SUMS SHA256
opendot-flash detach

opendot-flash bench save NEW_DIR
opendot-flash bench break uboot_a|uboot_b BROKEN_FIT SHA256 SAVED_DIR SUMS_SHA256
opendot-flash bench restore SAVED_DIR SUMS_SHA256
opendot-flash block status UNIT_SHA256
opendot-flash block save UNIT_SHA256 BLOCK NEW_FILE
opendot-flash block write UNIT_SHA256 BLOCK FILE SHA256 SAVED_DIR SUMS_SHA256
opendot-flash table status UNIT_SHA256
opendot-flash table add UNIT_SHA256 0|1 whole|torn front|behind
opendot-flash table drop UNIT_SHA256 0|1
```

The second group is only for the hardware checks, see [below](#hardware-checks-h1-to-h8) and [check 7](#check-7-the-volume-table).

A refusal prints `REFUSED` and has written nothing. `FAILED` means that a write or a check went wrong: stay in the flasher and repeat the command or go back. An `attach` that finds another unit or another volume table is `FAILED` too, because attaching writable UBI may already move or erase blocks; it detaches again. Only `VERIFIED` means that a volume was read back in full. Both errors exit with 1.

- **Every command** first requires 8 MTD partitions of which only `mtd7` is writable, and no write guard. All except `attach` and `detach` also require the 17 volumes with their names, sizes and types beforehand; `attach` checks them as soon as it can.
- **`attach UNIT_SHA256`** compares the fingerprint of the unit, the SHA-256 of the whole `idme_nand` volume. `write`, `access`, `provision` and `rollback` refuse until this has succeeded, and check it again every time. Without the argument it attaches for reading only: `status`, `verify` and `baseline` work. The fingerprint identifies the unit: never commit or post it.
- **`write`** accepts `boot_*`, `system_*`, `uboot_*` and `cache`. It refuses the slot that U-Boot starts and a slot that one of the two record copies still names. `boot_X` is emptied before `system_X` is written, so a cut never leaves a new system behind an old FIT.
- **Files** must be complete and of the right kind. `boot_*` takes a FIT that is not cut and does not have the size of a U-Boot container. `system_*` takes a SquashFS that is not cut. `uboot_*` takes a container of exactly 1,032,192 bytes in which every configuration declares `anti-rollback-version` 2, no node declares another value, `conf-1` exists, and only zeros follow the FIT. Every sha256, sha1, md5 and crc32 value in it must match. This holds for `rollback` too: there is no way to write a container with another version.
- **`write-pair`** takes the two containers of one `tools/make-uboot-pair.sh`. Both must carry one valid slot stamp, A in the first and B in the second, have the shape that `opendot-uboot` accepts (one image, one configuration, sha256, sha1 or crc32 hashes, an ARM64 loader for 0x44e00000 of at most 921,600 bytes), and be equal apart from the slot byte, the id and the hashes. It needs the same record as `write uboot_a`, writes and reads back `uboot_a`, then `uboot_b`, then compares the two volumes once more. If only `uboot_a` is sound at the start, `uboot_b` comes first. After a power cut run the same command again, or go back with `rollback begin`. It does **not** check the public keys that the loader carries; `opendot-uboot describe` does that on the workstation.
- **`write uboot_a`** and **`write uboot_b`** are for containers without a stamp, the same file in both. They refuse half of a stamped pair.
- **`write uboot_a`** needs a record that names slot B and marks both slots bootable, and systems that match its build ids. **`write uboot_b`** needs `uboot_a` to read back as the same file. While `uboot_b` is torn, a `uboot_a` that can be read in full is not changed, also not by `rollback`: first write `uboot_b` with the file that `uboot_a` holds.
- **`write cache`** needs two identical valid copies, a sequence above the present one, and for every bootable slot the system with the named build id and a FIT in `boot_X`. It does not know whether that FIT belongs to the system; steps 5, 7 and 8 show that. If there is a record now, slot A must also hold a FIT and a system, because U-Boot starts slot A while `cache` is empty. It runs `ubiupdatevol -t`, requires `upd_marker` 0, writes the record, and requires `upd_marker` 0 again.
- **`rollback`** accepts the steps only in the order of the plan. `begin` reads which loaders are sound and which slot the record names. The progress is kept in RAM: after a restart begin again. If `uboot_b` becomes unreadable between `begin` and the `uboot_a` step, the tool refuses `uboot_a`: start the flasher again and begin again. `uboot_a` and `uboot_b` may differ when it begins: between the two writes of a pair they always do. The first loader is accepted as such, the second must be the same file, or the other half of the same stamped pair. If only `uboot_a` is sound, `uboot_b` comes first. Volumes that already hold their file are not written twice, except `cache`: it is emptied and written each time.
- **`access ACCESS_DIR`** puts the files that stage 1 reads from `userdata/techo5-linux/` on a unit that does not have this directory yet, before the first `provision`. `ACCESS_DIR` holds `wpa_supplicant.conf`, `authorized_keys`, `dropbear_ed25519_host_key` and, if wanted, `wlan-mac`, and nothing else. `wpa_supplicant.conf` has at most 64 KiB, a newline at the end and no NUL or CR byte. One bad line in a block makes `wpa_supplicant` drop the whole file, so every `network={` block is checked in full: an `ssid` in quotes or hex digits; a `psk` in quotes (8 to 63 bytes) or as 64 hex digits (not with `key_mgmt=SAE` alone), or `key_mgmt=NONE`; `proto`, `pairwise`, `group`, `ieee80211w`, `scan_ssid`, `priority`, `disabled` and `mode` with their usual values. Each field stands there once, and no comment follows a value. At least one block must be an enabled one of a normal client (no `disabled=1`, no `mode` other than 0). A `country` is two capital letters. A refusal names the line, not its content. `authorized_keys` has 1 to 4 different `ssh-ed25519` keys, one on a line, without options or comments. The host key is the 83 bytes of a Dropbear ed25519 key. `wlan-mac` is one line with the address of one station in lowercase hex digits, with or without colons. No message shows the content of these files. The command never formats `userdata`: if it does not mount read-only, it refuses, because it may never have been formatted. It writes into `techo5-linux.new`, syncs, renames it to `techo5-linux` and compares every file, so a power cut leaves either no `techo5-linux` or the whole one. Run it again after a cut. It refuses a `techo5-linux` that is there already, unless that holds exactly these files with their modes and owner, which it then only verifies. The rest of `userdata` must not change.
- **`access check`** only reads. It mounts `userdata` read-only, reads all of it, and refuses if it holds `opendot`, `techo5-linux`, a first backup, or what a cut left of the last two. It changes nothing, not even an unfinished directory.
- **`access undo ACCESS_DIR`** removes `techo5-linux` if it holds exactly the files of `ACCESS_DIR`, and what a cut left of `techo5-linux.new`. It refuses while `userdata` holds `opendot` or its first backup, so it comes after `rollback userdata`. Run it again after a cut.
- **`rollback factory SUMS SHA256`** puts a new unit back without a slot record. `SUMS` is the `SHA256SUMS` of a [`save`](#saving-the-volumes) of all volumes of the same unit, made before the first write, and `SHA256` is the hash of that list. `uboot_a.bin` and `uboot_b.bin` must lie beside it: both pass the checks for `uboot_*` files before anything else happens. The steps are the usual `rollback VOLUME FILE SHA256` in the order `system_b`, `boot_b`, `system_a`, `boot_a`, `cache`, `uboot_b`, `uboot_a`, `userdata`. If only `uboot_b` holds a sound loader at the start, `uboot_a` comes before `uboot_b`. If neither does, the command says so and goes on: do not start from the NAND before the loader steps. A step takes only a file of the full size of the volume with the SHA-256 that the list has for it. `boot_*`, `system_*` and `cache` may hold anything, and no slot has to stay bootable. The loaders come last, so that the tested loader starts after a power cut before them. Between the two loader steps they may differ. After a restart of the flasher run `rollback factory` again and repeat all the steps: a volume that already holds its file is not written twice, except `cache`, which is emptied and written each time. Then run `access undo`.
- **`provision`** changes only `userdata/opendot` and compares `techo5-linux` before and after. Before the first change it saves the previous content as `userdata/opendot.before.tar` and compares it. **This first backup is never replaced.** If it exists, `provision` writes the new files but makes no other backup: it copies the first one to `BACKUP_TAR`, or, if that file exists already, requires it to be the same. `baseline` only copies it out.
- **`rollback userdata`** accepts only the first backup, restores and compares it, and removes it from `userdata` as the last action. Without a stored backup nothing was changed, or a way back has finished: then it only checks that `userdata/opendot` already matches the given tar, and removes an unfinished backup if a cut left one.
- **`provision`** also refuses `satellite.args` with a line that starts with `--output`, or with the word `speaker` anywhere, while playback is on hold.

**After a successful session `opendot.before.tar` stays on `userdata`**, readable by root only. It holds the previous API key and, if there was one, the previous OTA seed, so treat the old key as still on the unit and do not use it again. The installed guarded kernel cannot remove the file. The kit deliberately has no command for it: a later USB session that wants a new starting point needs a reviewed way to retire the old backup, because until then `provision` keeps the first one.

`tee*`, `idme_nand`, `persist`, `mcupm_*` and `scp_*` cannot be written at all. `misc` can be written only by the commands for the hardware checks.

The shell of the flasher cut a pasted line at about 1024 characters in December. Send files with [`transfer.py`](#transfer), not long commands.

## Hardware checks H1 to H8

[uboot-wifi-ota.md](uboot-wifi-ota.md#hardware-checks-before-the-port-is-closed) describes the checks and `tools/uboot-presealing.py`, which makes and judges the files. The flasher needs three things for them that the plan itself does not: a stamped pair (H2), a loader that BL2 must refuse (H6, H7), and raw blocks of `misc` and `uboot_*` (H4, H6, H7). H3, H5 and H8 run in OpenDot.

**These commands make the unit hard to start on purpose.** Use them only on the unit on the bench, with USB, after its RAM recovery has worked in the same session.

One round, after a start of the flasher:

1. `attach UNIT_SHA256`, then `bench save DIR`. It copies `uboot_a`, `uboot_b` and `misc` and prints the SHA-256 of `DIR/SHA256SUMS`. It refuses unless both loaders are sound and `misc` starts a slot marked successful. Fetch `DIR` to the workstation: the flasher's RAM is lost at every restart. Save again when another slot was committed, because `restore` brings back exactly this state.
2. H6 and H7 with a broken loader: `uboot-presealing.py broken DIR/uboot_b NEW`, then `bench break uboot_b NEW ...`. The file must differ from the volume in one bit of the loader. The other loader must be sound, and `misc` must start the other slot.
3. `detach`, then `block status`. It reads all of `mtd7`, names the blocks of `misc` and of the loaders, and the nearest free ones in front of and behind `misc`. `block save` copies one of them.
4. `uboot-presealing.py block SAVED NEW ...` on the workstation, then `block write`.
5. **Do not attach UBI again**, because it would clean up what was just made. Leave the flasher with a cold start and take the probe.
6. Start the flasher, `attach`, `bench restore DIR`. If the blocks changed, repeat from step 3 with a new `block save`.

| Check | `uboot-presealing.py block` | Written to |
|---|---|---|
| `h4-copied-misc`, `h4-copied-uboot` | `--copy` | the same block |
| `h4-newer-behind`, `h4-newer-in-front` | `--record 8e1f --sqnum 1` | the free block behind, in front |
| `h4-blank-newer` | `--sqnum 1 --copy --blank` | a free block |
| `h6-unloadable`, after `bench break uboot_b` | `--record 8e1f --sqnum 1` | the same block |
| `h7-failed-a`, after `bench break uboot_a` | `--record 1f8e --sqnum 1` | the same block |
| `h7-default-record`, after `bench break uboot_a` | `--record none --sqnum 1` | the same block |
| `h7-both-zero` | `--record 0000 --sqnum 1` | the same block |

UBI sets the copy flag itself when it moves a block. If `block status` shows `copy flag 01` for the block that was saved, add `--copy` to every line of the table: without it `uboot-presealing.py` leaves the checksum of the old data in the header, and `block write` refuses the file.

`block write` accepts nothing else. UBI must be detached, the unit's fingerprint is read from the raw NAND, and the file must be a whole block that equals the present one except for: the copy flag with its length and checksum, a sequence number up to 1000 higher, and for `misc` the two slot bytes, a removed record or blank data. A loader block keeps its data and is replaced only in place. A record that arms slot B needs a sound `uboot_a`, one that arms A a sound `uboot_b`, and the others two sound loaders, only a removed record one. A second block of `misc` needs a higher sequence number, since UBI cannot attach with two equal ones, and a free block that is really blank. Exactly one block is erased and written, page by page, and read back.

**If `block write` fails or is cut,** `misc` may be missing. BL2 is then expected to start slot A; do not try that out, but `attach` and `bench restore`. The restore writes the loaders first and `misc` last, and it takes the state from `DIR` only if its hashes, its unit and the given SHA-256 of `SHA256SUMS` are right. During a way back all of these commands refuse. A session that is given up with a changed `misc` starts with `bench restore`, then `rollback begin`, because `rollback` does not touch `misc`.

`nandwrite` and `flash_erase` are in the flasher too. `opendot-flash` uses `flash_erase` for its one block and reads it back, because `flash_erase` skips a bad block and still ends with 0. It does not use `nandwrite`: after a write error that program erases the block and goes on with the **next** one, which nobody checked and which it does not erase. Do not call either by hand.

## Check 7: the volume table

This is the procedure for step 7 of [Writes to NAND](buildroot.md#writes-to-nand). UBI keeps its volume table in two blocks with the same content, table 0 and table 1. Every `ubiupdatevol` replaces both, one after the other: the new copy goes into a free block, then the old one is erased. A power cut in between leaves two copies of one table block, the newer one whole or torn. Linux copes with both. What BL2 does with them is not known, and BL2 needs the table to find `uboot_a` and `uboot_b`. `opendot-flash table add` makes these states on purpose.

**Status:** tested on the synthetic NAND (`raw_table`), never on an Echo. A run needs USB on the bench unit, a full NAND dump from the same session, a finished review by `risk-reviewer`, Jakub's approval in the executing thread, and the Echo lock.

**This check can cost the unit.** The way back needs the USB download mode of BL2, and nobody has shown that BL2 opens it before it reads the volume table. What is known: the window opens on every cold start and warm reset seen so far, and it does not depend on `misc` or `uboot_*`. All those starts had a whole table. If BL2 stopped at the table first, nothing could repair the unit.

**Static evidence, not a proof.** An earlier static analysis of the BL2 binary, made on Jakub's Mac, lists this order:

| Step of BL2 | What it does |
|---|---|
| 10 | starts the thread for the USB download, in parallel with step 11 |
| 11 | NAND, bad-block table, partitions, UBI attach |
| 12 | waits for the USB thread to end |

The USB thread waits at most 1000 ms for the host. By this order the window would open before BL2 depends on the volume table. The limits of this evidence:

- It was never tried on hardware.
- It does not say what happens to the window if step 11 fails or resets the unit early. That is exactly the case this check can create.
- The analysis itself is not in this repository, and nobody repeated it for this page.

So it does **not** make this check safe, and it does not count as the evidence below. The check runs only after one of these two:

- evidence that BL2 opens the window first, for example a serial log of BL2 that shows the handshake before the first UBI message, and that the window stays usable when the attach fails. Such a log needs UART0 of the board to be wired (1.8 V). No unit has that today, and the USB serial console of OpenDot shows nothing of BL2;
- Jakub has written in the executing thread that this unit may be lost.

**Before the first round:** the flasher has started over the USB download mode of BL2 in this session, `attach UNIT_SHA256` and `status` show the expected unit, both loaders are the pair that will stay on the unit, and OpenDot has started cold with it. Do H1 to H8 first: they show that BL2 reads the raw blocks as expected.

One round:

1. Start the flasher. `attach UNIT_SHA256`, then `detach`.
2. `table status UNIT_SHA256`. It must find each table block exactly once, both with the same content, both loaders sound, and in `misc` a loader slot that is marked successful. Note the two block numbers and the free blocks in front and behind.
3. `table add UNIT_SHA256 0|1 whole|torn front|behind`, as in the table below. Go on only after `VERIFIED`. After `FAILED` do **not** attach UBI: run `table drop UNIT_SHA256 0|1`. After `DROPPED`, or if it finds no second copy, go back to step 1. For any other refusal see the way back below.
4. **Do not attach UBI and do not reboot.** The tool has already run `sync`. Remove the power for 10 s and start cold, without the USB download mode. A `reboot` would be a warm start first: it would use up the state, and the cold start after it would show nothing.
5. Watch this first start from power-on. With UART0 wired, save the log of BL2. Without it only the result can be seen: whether OpenDot comes up over USB and Wi-Fi, and in `/chosen` which loader started it (`opendot,fit-sha256`, the id of the stamped pair). OpenDot attaches UBI and cleans up, so the state exists for one start only.
6. Start the flasher again, `attach`, `detach`, `table status`. Each table block must be there once again, and both loaders sound. UBI erases the copy it did not keep in the background, so if `table status` still finds two, `attach`, wait 10 s, `detach` and look again.
7. Start OpenDot cold once more, now with the table that UBI has cleaned up. After a whole copy the table block has moved, and this start shows that BL2 finds it in its new place. Only then begin the next round.

| Round | Table block | Newer copy | Place |
|---|---|---|---|
| 1, 2 | 0 | whole | front, behind |
| 3, 4 | 0 | torn | front, behind |
| 5, 6 | 1 | whole | front, behind |
| 7, 8 | 1 | torn | front, behind |

Step 7 of the list in `buildroot.md` asks for four states. Both places are tried because BL2 may keep the first or the last copy it meets. If `table status` shows `none` for one place, that round cannot be done: write that down, it is not a pass.

**It passes** when BL2 loads U-Boot in the first start and in the clean start of every round that was done, with at least one place for each of the four states.

**If BL2 does not load U-Boot,** stop: check 7 has failed, and the case stays open. The way back:

1. Start the flasher over the USB download mode. **Do not run `attach`.** After a whole copy it would keep the copy that BL2 did not accept and erase the old one.
2. `table drop UNIT_SHA256 0|1` with the table block of the round. It erases only the added copy.
3. After `DROPPED`: `attach`, wait 10 s, `detach`, `table status`. Only the old copy is left now, so the attach is safe. UBI gives the blank block its header back in the background, and a `detach` that comes too early cancels that. So `table status` must list the same free blocks as in step 2 of the round. If it lists another one, `attach`, wait 10 s, `detach` and look again. Go on only when they are the same: then the NAND holds what it held before step 3 of the round.
4. Start cold. BL2 must load U-Boot as before the round.
5. If `table drop` finds no second copy, UBI has already cleaned up. Then BL2 does not accept the table in its new place, or the fault is another one.
6. If `table drop` refuses for any other reason, a header is damaged or the copies are not what `table add` made.

In cases 5 and 6, and if step 4 fails, stop: write nothing more, do not run `attach`, and take it to Jakub and the reviewer with the output. The full dump from the start of the session is the last way back, and restoring it needs a procedure of its own, which does not exist.

**What `table add` does.** It requires UBI to be detached, the right unit, both table blocks exactly once and equal, two sound loaders, `misc` once with a loader slot that is marked successful, and no way back in progress. It writes one block that UBI has marked as free and that is really blank, in front of or behind the block in use, the nearest one. The new copy has the header that Linux gives such a copy: copy flag, length and checksum of the data, and the highest sequence number on the NAND plus one. A torn copy has the same header and no data at all. That is the state right after Linux has written the header, and the hardest one for a reader that trusts the sequence number. The 17 records of the table all lie in its first page, so a copy with some of its pages would look whole to a reader that does not check the checksum. The tool reads the block back. It never erases or writes the block in use.

**What `table drop` does.** It requires UBI to be detached, the right unit, the other table block exactly once, and exactly two copies of this one, both with a sound header. The older copy must be the same as the other table block, and the newer one must hold only what `table add` writes: the same pages from the start, then nothing. It then erases the block with the newer copy, checks that it is blank and that the older copy has not changed. UBI gives the blank block a new erase counter at the next attach.

**What it does not cover:**

- The newer copy has the same content as the old one. A real cut while the update marker is set leaves a newer copy that differs in that marker, and two table blocks that differ from each other.
- A cut in the middle of a page can leave unstable bits that no tool can write.
- A cut while the old copy is erased leaves the new copy and a half erased block.
- `table add` erases the free block and writes its old erase counter back, so one erase of that block is not counted.

**If this check is not done.** It can cost the unit, so leaving it out is a valid decision, but not a pass. Then only the other proof of the [plan](non-usb-update-plan.md#before-closing-the-case) can stand in for it, the same one as after a failure. It needs no damaged table: checks 0 to 6 pass, and the raw dumps show with `tools/nand-checks/nand-dump-compare.py` that no update from the installed system ever writes the two blocks of the table.

A whole round moves the table block for good, so the table is not where the dump of step 6 in `buildroot.md` had it. Do step 6 before check 7, or compare with a dump taken after it.

## Slot records

Make them from the exact SquashFS files. `OLD_A` and `OLD_B` are the systems now on the unit: `system_a.bin` and `system_b.bin`, the full volumes that [step 2](usb-session-procedures.md#step-2-backup) saves. So the records with `OLD_A` or `OLD_B` can only be made then, before step 3. Make the other two before the session. A file from another place is good enough only for a rehearsal, because nothing shows before step 2 what the unit really holds.

```sh
R=tools/usb-flasher/make_record.py
$R --seq 8 --active a --system-a OLD_A --system-b NEW_B first
$R --seq 9 --active b --system-b NEW_B b-only
$R --seq 10 --active b --system-a NEW_A --system-b NEW_B both
$R --seq 1000 --active a --system-a OLD_A back-a
$R --seq 1000 --active b --system-b OLD_B back-b
```

Each command prints the SHA-256 that `opendot-flash` needs. The way back uses one of the last two and ends with the `cache` content saved in step 2. The sequence of these two does not have to be higher, because `cache` is emptied first. The commit time in the records is 0, because the flasher has no clock; nothing decides by it.

If `cache` on the unit does not hold sequence 7 any more, choose numbers above the one that `opendot-flash status` shows.

## Record of the session

Note the commit of the kit, the SHA-256 of the flasher FIT that passed, and the SHA-256 of both U-Boot containers with the commit in the `ORIGIN` file of their pair. Before the session compare the FIT that U-Boot is about to load with that note.

## Transfer

The flasher has no network, only a shell on a USB serial port. `tools/usb-flasher/transfer.py` moves files over it: images and settings to the RAM of the Echo, saved files, the raw NAND dump and whole volumes back. It runs on Linux and macOS with Python 3.9 or newer and needs no other package. It never writes the flash.

It does not need another flasher. It sends the helper that the web flasher uses, `web-flasher/shared/od1.sh`, to `/run/od1` itself and compares its SHA-256 before it uses it. Everything else that it needs is in the FIT.

### Commands

Run them in a checkout of this repository, on a computer with the Echo in the flasher:

```sh
T=tools/usb-flasher/transfer.py
python3 $T check
python3 $T dump ~/opendot-dump
python3 $T put cannoli-612.itb
python3 $T put stage
python3 $T get /run/before.tar ~/opendot-dump/before.tar
python3 $T save ~/opendot-volumes
```

| Command | What it does |
|---|---|
| `check` | Shows the free RAM, the partitions and whether `opendot-flash` is the one of this checkout, then sends 1 MiB there and back. Run it first |
| `put SOURCE [NAME]` | Sends a file or a folder to `/run/kit/NAME`. Without `NAME` it keeps its own name. For a folder it also checks that the Echo holds exactly the same files |
| `get SOURCE [TARGET]` | Fetches a file or a folder. A `SOURCE` that does not start with `/` is a name under `/run/kit` |
| `dump FOLDER` | Fetches all 8 MTD partitions with OOB as `mtd0.bin` to `mtd7.bin`. `--mtd 7` fetches only one |
| `save FOLDER [VOLUME...]` | After `opendot-flash attach`: fetches `boot_a`, `boot_b`, `system_a`, `system_b`, `cache`, `uboot_a` and `uboot_b` as whole volumes, `boot_a.bin` and so on. It only reads. Name volumes to fetch only those |

On Linux it finds the port by the USB ids `0525:a4a7`. On macOS it takes the only `/dev/cu.usbmodem*`, whatever device that is, so **unplug other USB serial devices on a Mac** or name the port before the command: `python3 $T --port /dev/cu.usbmodem101 check`. The first line shows which port it uses.

**Only `VERIFIED` means success.** The line gives the size and the SHA-256 that both sides computed. For `opendot-flash write` use this hash and the path `/run/kit/NAME`. `transfer: FAILED` ends with exit code 1. The file that failed was not put in place, but files of the same folder that already printed `VERIFIED` stay.

To see the hashes again later:

```sh
cd ~/opendot-dump && sha256sum -c SHA256SUMS
cd ~/opendot-dump && shasum -a 256 -c SHA256SUMS
```

The first line is for Linux, the second for macOS.

### Order and care

- **Make the dump before the first `attach`, and `save` after it.** Attaching writable UBI may already move or erase blocks, so `dump` refuses while UBI is attached. After a `detach` it cannot know that UBI was attached before.
- **Close every other program that uses the port**, for example `screen`. The tool locks the port, and a second program would take part of the answers.
- **On Linux, stop ModemManager from probing the port** and give yourself access to it. `tools/opendot-flasher/70-opendot-flasher.rules` does both.
- **Keep the dump private.** It holds the Wi-Fi password, the keys and the serial number of the unit. `dump`, `get` and `save` refuse a folder inside a git work tree, also when a symbolic link leads there, and make files that only you can read.
- **The RAM of the Echo is empty after every restart.** Run the same `put` again.

### After an error

Every block has its own SHA-256. A block that arrives damaged, cut or not at all is sent again, up to five times. If the port disappears, the tool waits a minute for it and goes on.

After a longer break, or after Ctrl-C, **run the same command again**. It goes on where it stopped, but only after both sides have hashed what is already there. If the hashes differ, that part starts over. After a restart of the Echo, `put` starts over, `dump` goes on, and `save` needs a new folder.

`put` builds the file under another name, compares the SHA-256 of the whole file and only then moves it into place. `get` does the same on the computer.

`dump` reads the NAND in pieces of 4 MiB, because the whole partition does not fit in the RAM. When a partition is complete, the Echo reads and hashes all of it a second time, and this must match the file on the computer. If not, the pieces that differ are read again. `SHA256SUMS` is written last: **a folder without it is not a finished dump.** With `--mtd` it lists only the partitions that you chose; a complete dump has all 8. The tool checks the free space first; the dump needs about 570 MB and 64 MiB must stay free.

- `WARNING ... uncorrectable bit errors at` names pages that the NAND could not correct. The dump is complete, but the data of these pages is not reliable.
- `UNSTABLE` in place of `VERIFIED`, and exit code 3, mean that such a piece also read differently each time, so nobody can say which copy is right. The hash of that partition is in the file `UNSTABLE`, not in `SHA256SUMS`. Do not continue the session with this dump without looking at the named pieces.
- A piece that changes **without** a reported error is refused.
- `is not what an earlier run saved` means that the folder holds pieces of another Echo, or that the NAND was written in between, for example by `attach`. The earlier pieces stay as they were. Use a new folder.

### Saving the volumes

`save` fetches the files that `opendot-flash rollback` and `make_record.py` need, 296,755,200 bytes for all seven. The Echo must be attached to the confirmed unit. Before it reads, and again at the end, the tool checks the id, size, `upd_marker` and `corrupted` of every volume, and that `idme_nand` is still the unit of `attach`. The fingerprint itself does not leave the Echo; `save.json` and the file `unit` hold only a hash made from it. `SHA256SUMS` covers the volumes and `unit`, and only the list of a save of all volumes is accepted by `rollback factory`.

It reads pieces of 16 LEBs. When a volume is complete, the Echo reads and hashes all of it a second time, and this must match the file. `SHA256SUMS` is written last: **a folder without it is not a finished save.** `save.json` stays in the folder and is only the note of the pieces.

After Ctrl-C or a lost connection the same command goes on, as long as the Echo has not restarted. After a restart it refuses the folder, because the volumes could have changed in between. A volume that reads differently the second time was probably written during the save: nothing is finished, so begin again in a new folder.

### Large files to the Echo

For every block of 256 KiB, `put` checks the size of the file on the Echo before and after it adds the block. The helper takes the size from the file system (`busybox ls -lnLd`) and accepts it only if a read with `busybox dd` at that place finds exactly the last byte, so a block costs the same at any position. Where the size is 0 or the read does not confirm it, the helper counts the whole file. How long a system volume takes on an Echo has not been measured.

`get` still gets slower the longer a file is: for every piece of 1 MiB the helper counts the whole file and then reads it from its start up to the end of that piece, twice. It counts because the size that the file system gives for a file in `/proc` or `/sys` is not its length.

### What was tested

`test_transfer.py` runs the tool against a simulated Echo: a pseudo-terminal, a BusyBox shell and the real helper. It covers uploads, downloads and dumps with flipped, missing and added bytes, damaged answers about partitions and bit errors, a lost connection, a restart of the Echo, a second run that continues, wrong hashes on either side, too little space, NAND that reads differently each time, and answers without end or with huge numbers. For `get` it covers symbolic links into a repository, in the target itself and in the folders above it. `dump` refuses a folder that holds any link. For `save` it covers an interrupted run, a restart, another unit, a volume that changes during the save, and folders with foreign content.

`lab/run_transfer.py` runs it against the real initramfs of the flasher in QEMU, with the init, the shell and the `nanddump` that will run on the Echo. The NAND is the synthetic one, in full size and filled with random data, with a bad block and a page that cannot be corrected. The script compares the dump with what it put into the NAND. It needs `lab/kernel` and `lab/parts` of a kit that `verify-option-b-kit.sh` has checked:

```sh
mkdir -p out/transfer
docker run --rm --init --network=none -v "$PWD:/repo:ro" -v "$PWD/out/kit/lab:/lab:ro" -v "$PWD/out/transfer:/work" -w /repo \
  opendot-usb-flasher-tools tools/usb-flasher/lab/run_transfer.py /lab /work
```

It passed on 23 December 2026 with the FIT `2d2929797e9834b711dd04537dfbf2ce99644125108cd80ce0eeeeba8a3955c2`: all 566,525,952 bytes of the 8 partitions were right, and the dump took 23 minutes on one emulated CPU. That FIT is older than the `table` commands. The final one differs in the script `opendot-flash` and was not used for that run.

It passed again on 25 December 2026 at commit `424c4d3e`, with the limits against damaged answers in `transfer.py` and the FIT of 23 December `bba7f7defd094ada7a88b44ea0939b7e52bd7c779d6f807e55d7e834d8a22121`. All bytes were right again, and the dump took 26 minutes on a busy host. Neither time says anything about the speed of an Echo.

It passed a third time on the same day with the FIT of the first flash, `59be50812f25fd544dba6285282bda1526e2f37f0161559d820068514caf09dc`: every byte was right, and the dump took 33 minutes on a busy host.

The first run also found an error that the simulated Echo had hidden. The BusyBox of the flasher has no `timeout`, which `od1.sh` used for every upload, so no upload could work. `od1.sh` no longer needs it, the simulated Echo now has only the commands that the tool uses, and `run_transfer.py` checks that the real BusyBox has them all.

`lab/run_save.py` takes the whole way there and back, also in QEMU with the init, the shell and the `opendot-flash` of the flasher:

| Phase | What it shows | Result on 24 December 2026 | Again at `424c4d3e` | With the FIT `59be5081…` |
|---|---|---|---|---|
| `prepare` | fills the synthetic NAND with known contents | 8 s | 5 s | passed, 6 s |
| `cut` | the Echo is killed in the middle of a `save`: the command fails and the folder does not look finished | passed, 258 s | passed, 126 s | passed, 169 s |
| `save` | that folder is refused after the restart; a new `save` is stopped with Ctrl-C and goes on; the five files are byte for byte what the fixture wrote; **no write and no erase, and the NAND is bit for bit the same** | passed, 1100 s | passed, 422 s | passed, 620 s |
| `forward` | new systems, boot images, records, the stamped loader pair and `userdata` are written | passed, 249 s | passed, 140 s | passed, 172 s |
| `restore` | `opendot-flash rollback` puts all of it back from the saved files, in its fixed order, with a record made from the saved `system_a.bin`; every volume has its old hash and the pinned volumes did not change | passed, 1041 s | passed, 645 s | passed, 1255 s |

```sh
mkdir -p out/save
docker run --rm --init --network=none -v "$PWD:/repo:ro" -v "$PWD/out/kit/lab:/lab:ro" -v "$PWD/out/save:/work" -w /repo \
  opendot-usb-flasher-tools tools/usb-flasher/lab/run_save.py /lab /work
```

The first `restore` ran into its time limit while it sent `system_a`, because `put` at that time counted the whole file on the Echo twice for every block. `forward` and `restore` then ran with `--virtio-kernel`, an `Image` of `lab/build-save-kernel.sh` that has a virtio console in place of the emulated UART, and `restore` sent the two system volumes in pieces of 8 MiB. The later runs used that `Image` in every phase, so the columns do not compare speed. **So nobody has sent a full system volume as one file to the flasher system.** A random file of 131088384 bytes went through the helper in one `put`, but in a container with a pseudo-terminal. The flasher FIT is the final one of [the record](#record-of-the-session) in its scripts and programs, but the lab boots the lab kernel, not the kernel of the FIT.

**Not tested:** a real Echo, its USB serial port and its speed, and macOS. The lab kernel has a UART instead of the USB gadget. So run `check` on the Mac or PC of the session, with the Echo in the flasher, before anything depends on it.
