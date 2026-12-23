# UBI write guard test (QEMU)

Boots Linux 6.12.120 with patch 0018 (`CONFIG_MTD_UBI_OPENDOT_GUARD=y`) on an ARM64 QEMU `virt` machine with the RAM-backed NAND model from `bootctl-ubi/lab/synthnand.c`, and checks what the guard allows and refuses. `build-kernel.sh uboot` builds a third one with patch 0019 for [`tools/uboot-ota-qemu/`](../uboot-ota-qemu/README.md), and `build-kernel.sh both` one with patch 0019 and the options for U-Boot and `userdata` together; this test uses neither. A second kernel without the patch (`unguarded`) serves as the negative control and as the way to read the flash back.

## Run

    tools/ubi-guard-qemu/run.sh [-j N] [--only REGEX] [--list]

`run.sh` builds both kernels (cross image, `--network none`, one build at a time under the lock file `GUARD_LOCK`, from the kernel tarball `GUARD_TARBALL`, by default `out/dl/linux/linux-6.12.120.tar.xz`) into `out/ubi-guard/`, then runs `guard_test.py` (`python3 -IB`, standard library only). It builds the guest `/init` (`guest.c`, static) and one DTB per set of `/chosen` properties in the tools image, and runs every QEMU boot in a container with no network, read-only root, no capabilities and 1800m. 98 boots, 81 cases (seed plus 80), about 1.5 to 2 minutes with `-j 3` on a loaded 14-core host. The last line is `RESULT PASS|FAIL cases=… failed=… checks=… time=…`; the exit status is non-zero on any failure, missing case (80 expected without `--only`) or unexpected console output. Logs of every boot: `out/ubi-guard/run/logs/`. After a change of the patch or of `synthnand.c` `build-kernel.sh` rebuilds the kernel tree. `build-kernel.sh userdata` builds the kernel with `CONFIG_MTD_UBI_OPENDOT_GUARD_USERDATA=y` for [`tools/userdata-guard-qemu`](../userdata-guard-qemu/README.md); this lab covers the option off.

## Proven (guarded kernel)

- Policy from `/chosen` for slot a/b x trial 0/1 x ten boot reasons (40 cases) and 20 malformed or missing property sets; `/sys/class/ubi/opendot_guard` is 0444, readable before attach, and holds the expected text.
- For each of the 17 volumes: VOLUP (with data and with 0 bytes), EBCH on LEB 0, 1 and 2 and with 0 bytes, EBUNMAP, EBER, EBMAP and a direct write. Protected volume: `EPERM`, no flash write, no update marker, content unchanged. Inactive slot: everything but VOLUP works and reads back. `cache`: only EBCH with data on LEB 0 and 1 works, everything else is refused like on a protected volume. Before each operation that must not write, the guest waits until the flash has been quiet for 40 ms, because UBI also moves blocks on its own.
- VOLUP is refused with `EPERM` on every volume in every boot, the inactive slot included, with no flash write and `upd_marker` 0, and neither copy of the volume table changes (`D.layout.guarded`; the unguarded kernel rewrites both).
- Repair at attach (`D.table.set`, `D.table.clear`): the unguarded kernel loses power while it writes the second copy of the table, once when it sets an update marker and once when it clears it. A read-only attach of the guarded kernel then fails without a flash write. The writable attach of the guarded kernel restores the table, still refuses VOLUP on the volume, leaves a marker that was set in place, and an atomic change of the inactive slot and of the `cache` record works.
- MKVOL, RMVOL, RSVOL, RNVOL (also an atomic swap), DET, a second ATT: EPERM, volume table and flash unchanged. `/dev/mtdN` open for writing: EACCES; changing ioctls on read-only descriptors: EPERM.
- Persistence: for 6 matrix cases the unguarded kernel reads all 17 volumes back.
- Forced scrub and `UBI_IOCSPEB` over all 17 volumes: blocks of `boot_*`, `system_*`, `cache` and `userdata` move and keep their contents; blocks of the other volumes and of the volume table stay where they are, without a flash write and without the background thread looping. The unguarded kernel moves them. The same holds for wear levelling. Attach after a cut in a VID header, in data and in an erase (torn partly or fully) works.
- A dirty UBIFS on `userdata` mounts read-only without a flash write; the read-write mount fails without a flash write.
- ubiblock on protected volumes reads and refuses a write open.
- Read-only MTD partition: ro_mode 1; the guarded kernel answers like the unguarded one with no flash write.
- Empty flash: attach fails with EPERM and nothing is written; unguarded it formats.
- Negative control: the same guest on the unguarded kernel; every operation succeeds and the guarded expectations are checked to fail on it.

## Not covered

Real NAND (bad blocks, bit-flip rates beyond the model), fastmap, UBI on another MTD or with a different PEB size, the real device tree and the stage 1 init, concurrency stress between user space and WL, kernels other than 6.12.120, power cuts during volume table updates, a volume table block that already shows bit flips at the attach, long wear levelling with the volume table held in place, `mtdblock`/`ubiblock` as a writer to a different layer, and the userspace tools (`bootctl`, the updater).

## Known false alarm

On a busy host a case can fail with `flash=2`, `66`, `68`, `130` or `132` instead of `0` on a refused operation on `cache`, with `res=EPERM` and `digest=same`. The guest counts every flash operation between two moments, and the wear-levelling thread sometimes finishes a move or an erase from an earlier, allowed operation in between. With `-j 6` this hit 4 of 210 case runs, and equally often on the kernel before the option `CONFIG_MTD_UBI_OPENDOT_GUARD_USERDATA` existed. Repeat the case; any other difference is real.

## Stock answers that differ from EPERM

- EBMAP on a mapped LEB of a protected volume returns EBADMSG (stock `ubi_leb_map`), not EPERM; only an unmapped LEB (cache LEB 0) reaches the guard. No flash write happens.
- BLKPG on a partition device returns EINVAL (stock), not EPERM.
