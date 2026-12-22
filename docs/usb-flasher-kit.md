# The USB flasher kit

Tools for the one USB session of [non-usb-update-plan.md](non-usb-update-plan.md), Option B. They build a Linux that starts from RAM and can write the UBI volumes, write only in the order of the plan, and check the whole session in QEMU beforehand.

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
| `tools/usb-flasher/check_fit.py` | checks a finished FIT byte by byte |
| `tools/usb-flasher/scan.py` | looks for binaries, addresses, serial numbers, keys and tokens in the kit's files |
| `tools/usb-flasher/lab/` | QEMU guests, fixtures and the lab kernel configuration |

`make_record.py` and `opendot-flash.sh` implement the record format of `bootctl/src/record.rs` again, because the flasher has no Rust program and the encoder has no command. The tests compare both with the golden record there and with U-Boot's own reader.

## Build and check

The kit needs a finished Buildroot output of this branch or another commit **without** the slot write guard. `build.sh` refuses a kernel with it.

```sh
tools/build-image.sh
tools/verify-option-b-kit.sh --build out/build out/kit out/dl/linux/linux-6.12.120.tar.xz
```

Without `--build` it checks the kit that is already in `out/kit`. Docker is needed; the checks run without network in an image made from `tools/usb-flasher/Dockerfile`. On a machine shared with other builds, start it under that machine's build lock. The results stay in `out/`, which git ignores.

The flasher is reproducible: the same Buildroot output and sources give the same FIT. Any change to `opendot-flash.sh` changes it, so note the SHA-256 of the file that passed and take exactly that file to the session.

What the script checks:

1. **Files in git.** No binaries, MAC addresses, private IPv4 addresses, serial numbers, keys or tokens in the kit; no tracked images; `out/kit` is ignored.
2. **Scripts.** `shellcheck -S warning`.
3. **`reboot_arg`.** A new build gives the same bytes. It is a static ARM64 program without interpreter, dynamic section or a segment that is both writable and executable.
4. **The FIT.** Its hashes, the kernel of the build without the guard, the device tree with `ubi0` as the only writable partition, no deadman, and exactly the expected files with their modes and contents. Ten altered kits must be rejected: missing, added or changed tools, a deadman, `ubi0` read-only, another partition writable, another device tree or kernel, a damaged FIT, and a guarded kernel.
5. **Slot records.** Layout, build ids and refusals, and the values that U-Boot's code reads from them.
6. **The flasher in QEMU.** The real kernel and initramfs start, say `no deadman` and still run after 60 s. Every tool runs on that kernel. `reboot_arg` refuses seven wrong calls, reports a restart that the kernel refuses, and restarts with each of its three words.
7. **The session on a synthetic NAND**, described below.

## The dry run

The same initramfs runs on a lab kernel with `bootctl-ubi/lab/synthnand.c`, which keeps the NAND in memory between virtual machines and can cut the power at a chosen flash operation. It has the 8 MTD partitions and 17 volumes of the Echo. Each phase below is a new start of QEMU on the NAND that the previous one left.

| Phase | Steps of the plan | Content |
|---|---|---|
| `prepare` | | the state of the bench unit: old U-Boot twice, the same old FIT twice, two old systems, record 7 for slot A |
| `slot_b` | 2, 3, 4 | refusals; `userdata/opendot`; `system_b` and `boot_b`; `cache` emptied, `upd_marker` 0, record 8 |
| `cut_cache` | 6 | a power cut between emptying `cache` and the new record |
| `record_b` | 6 | after the cut slot A is complete and U-Boot starts it; then record 9 |
| `forward_a` | 7 | `system_a`, `boot_a`, record 10 |
| `uboot_first` | 9 | `uboot_a` alone |
| `uboot_cut` | 10 | a power cut inside `uboot_b` |
| `uboot_second` | 10 | while `uboot_b` is torn, a change of `uboot_a` and a way back are refused; with a damaged `uboot_a` too it can be written again; then `uboot_b` |
| `rollback_cut` | way back | every other volume is refused before `uboot_a`; a damaged `uboot_a` blocks `uboot_b`; a power cut inside `boot_a` |
| `rollback_again` | way back | the whole way back from the start; every volume and file is as before |

After each command the lab reads the log of the synthetic NAND and compares which volumes were written or erased with what the step allows. During a refused command the flash must not change at all. After each change of `cache`, U-Boot's own decision code gets the two copies and must choose the expected slot, also for `try-a` and `try-b`.

### What QEMU does not show

- The real SPI-NAND, its driver and bad blocks, the MT8519, BL2, the RAM U-Boot, the USB serial shell and the hardware watchdog.
- The flasher's own kernel writing NAND. It cannot run the synthetic NAND, so the writes are tested on the lab kernel with the same user programs.
- The new system starting, the write guard and the OTA steps 11 to 17. The branches `t3-hp/ota-nand-write` and `t3-hp/ota-cannoli-installer` have their own labs for these.
- What BL2 does with a volume table that a power cut left half written. See the plan, "Decision about the volume table".

## opendot-flash

```text
opendot-flash attach
opendot-flash status
opendot-flash write VOLUME FILE SHA256
opendot-flash verify VOLUME BYTES SHA256
opendot-flash provision STAGE_DIR NEW_BACKUP_TAR
opendot-flash rollback begin
opendot-flash rollback VOLUME FILE SHA256
opendot-flash rollback userdata BACKUP_TAR SHA256
opendot-flash detach
```

A refusal prints `REFUSED` and has written nothing. `FAILED` means that a write or its check went wrong: stay in the flasher and repeat the command or go back. Only `VERIFIED` means that a volume was read back in full. Both errors exit with 1.

- **Every command** first requires 8 MTD partitions of which only `mtd7` is writable, no write guard, and the 17 volumes with their names, sizes and types.
- **`write`** accepts `boot_*`, `system_*`, `uboot_*` and `cache`. It refuses the slot that U-Boot starts and a slot that one of the two record copies still names. `boot_X` is emptied before `system_X` is written, so a cut never leaves a new system behind an old FIT.
- **`write uboot_a`** needs a record that names slot B and marks both slots bootable, and systems that match its build ids. **`write uboot_b`** needs `uboot_a` to read back as the same file. While `uboot_b` is torn, a `uboot_a` that can be read in full is not changed, also not by `rollback`: first write `uboot_b` with the file that `uboot_a` holds.
- **`write cache`** needs two identical valid copies, a sequence above the present one, and for every bootable slot the system with the named build id and a FIT in `boot_X`. It does not know whether that FIT belongs to the system; steps 5, 7 and 8 show that. If there is a record now, slot A must also hold a FIT and a system, because U-Boot starts slot A while `cache` is empty. It runs `ubiupdatevol -t`, requires `upd_marker` 0, writes the record, and requires `upd_marker` 0 again.
- **`rollback`** accepts the steps only in the order of the plan. `begin` reads which slot the record names. The progress is kept in RAM: after a restart begin again. If `uboot_b` becomes unreadable between `begin` and the `uboot_a` step, both commands refuse: start the flasher again and repair `uboot_b` first. Volumes that already hold their file are not written twice.
- **`provision`** changes only `userdata/opendot`, saves its previous content first, and compares `techo5-linux` before and after.

`tee*`, `idme_nand`, `persist`, `misc`, `mcupm_*` and `scp_*` cannot be written at all.

The shell of the flasher cut a pasted line at about 1024 characters in December. Send files, not long commands.

## Slot records

Make all of them before the session, from the exact SquashFS files. `OLD_A` and `OLD_B` are the systems now on the unit, as files or as the full volumes saved in step 2.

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

## Transfer

The flasher has no network, only a shell on a USB serial port. **The repository has no program for the host side**, and this kit does not add one. It must send files of about 7 MB and fetch the raw dump. `mtd7` with OOB is about 565 MB, more than the RAM of the unit, so read it in parts with `nanddump --oob -s OFFSET -l LENGTH`, check each part's SHA-256 on both sides and delete it.
