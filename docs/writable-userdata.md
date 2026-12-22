# Writable userdata

An OpenDot system reads settings from the shared `userdata` volume but, by default, cannot write there. `OPENDOT_WRITABLE_DATA=1` builds an image that can: after a committed boot it mounts `userdata` at `/data`, and programs save small files under `/data/opendot` through one helper. This is meant for the Wi-Fi profiles of [Improv](improv-ble.md), the satellite's settings and the room temperature calibration.

The switch is off by default. With it off, the kernel refuses every write to `userdata` as before, and the image contains neither the mount script nor the helper.

**Not yet on hardware.** Everything below was tested on a synthetic NAND in QEMU. Before an image with this switch goes to a unit, the [bench checklist](#bench-checklist) and Jakub's approval are needed.

## What each boot does

`userdata` is UBI volume 12 with 791 eraseblocks (about 204 MB). TECHO5 and Fire OS use it too.

| Boot | `/data` |
|---|---|
| Committed (`opendot,trial` 0, reason `normal`, `trial-failed` or `trial-load-failed`), fail count 0, healthy volume, at least 16 MiB free | read-write |
| Trial, fallback, unknown reason, fail count other than 0, `ubi0` in read-only mode, damaged volume, less than 16 MiB free | read-only |
| Volume missing, empty, foreign or impossible to mount | empty read-only tmpfs |
| Both slots keep failing (reason `both-failing` or fail count 6 or more) and the image has its own Wi-Fi and SSH configuration | `userdata` is not mounted at all, neither by stage 1 nor later; empty read-only tmpfs |

In each of these boots Wi-Fi and SSH start without `/data`, provided the image has its own configuration. The [limits](#limits) name two exceptions: a volume that hangs or crashes stage 1, and a stored Wi-Fi profile that is valid but wrong. Updates work in committed boots only, as before. `/etc/init.d/S42opendot-data status` prints the state, which is also in `/run/opendot/data-state` and in the kernel log:

- `persistent`: writable.
- `read-only: <reason>`: saved settings can be read, nothing can be saved in this boot.
- `unavailable: <reason>`: `/data` is empty.
- `pending`: the mount is still running.
- `persistent: did not stop`: `stop` could not make it read-only, or a worker that finished too late could not, because a program kept a file open for writing.

The state is not updated when a write error makes UBIFS read-only later in the boot. A save then fails, and `stop` reports `read-only: a write failed`.

After an update the new system runs as a trial, so its `/data` stays read-only until the first restart after `bootctl commit`.

## Kernel

`CONFIG_MTD_UBI_OPENDOT_GUARD_USERDATA` extends the [write guard](buildroot.md#writes-to-nand) (patch `0018`). It has no default and only `buildroot/board/cannoli/writable-data/linux.fragment` sets it. In a committed boot `/sys/class/ubi/opendot_guard` then reads `cache boot_b system_b userdata` (or the slot `a` names), and the UBI functions that UBIFS uses inside the kernel may write, map, unmap, change and erase blocks of the volume named `userdata`. In a trial and in any boot that is not committed the text and the rules are those of the kernel without the option.

What stays refused in every boot, with the option on:

- opening `/dev/ubi0_12` for writing. Only UBIFS writes `userdata`; `ubiupdatevol` and the UBI ioctls cannot, so no program can truncate the volume by mistake;
- `uboot_*`, the running slot, `tee*`, `scp_*`, `mcupm_*`, `idme_nand`, `persist` and `misc`;
- creating, removing, resizing and renaming volumes, attaching and detaching;
- opening any `/dev/mtdN` for writing.

The guard protects against mistakes, not against a hostile root, as before.

### Does writing `userdata` touch the volume table?

No. This matters because a power cut while the volume table is written leaves a state that Amazon's BL2 may not accept, and then only USB could repair the unit ([buildroot.md](buildroot.md#writes-to-nand), step 7).

In Linux 6.12.120 the table is written by two functions:

| Function | Called from | Operation |
|---|---|---|
| `ubi_change_vtbl_record()` | `upd.c` `set_update_marker()`, `clear_update_marker()` | `ubiupdatevol` through the volume's character device |
| | `vmt.c` create, remove, resize | volume ioctls |
| | `build.c` `autoresize()` | attach, for a volume with the auto-resize flag |
| `ubi_vtbl_rename_volumes()` | `vmt.c` `ubi_rename_volumes()` | rename ioctl |

`create_vtbl()` also writes it, only at attach, for an empty flash or when one of the two copies is damaged. `ubi_start_leb_change()`, the atomic change, does not set the update marker.

UBIFS (`fs/ubifs/`) calls only `ubi_open_volume*()`, `ubi_close_volume()`, `ubi_get_device_info()`, `ubi_get_volume_info()`, `ubi_is_mapped()`, `ubi_leb_read()`, `ubi_leb_write()`, `ubi_leb_change()`, `ubi_leb_map()`, `ubi_leb_unmap()` and `ubi_sync()`. None of them reaches either function. UBIFS keeps its size, its free space and its clean or dirty state in its own superblock and master node inside the volume. The option also adds no way in: the guard refuses volume operations and the writable open of `userdata` before the update marker.

The lab checks the same at run time. It compares the contents and the physical places of both table copies before and after each case and counts the flash operations on them.

What remains with BL2:

- **More block traffic.** Writing makes UBI erase, program and move blocks. A power cut can leave a torn block, or two copies of one block, of `userdata`. BL2 scans the same UBI for `uboot_*`. TECHO5 and Fire OS write `userdata` on this UBI all the time, so BL2 meets such states on the stock system too, but this was not tested against BL2.
- **Places of other blocks.** The guard still never moves blocks of `uboot_*` or of the table. A write to `userdata` can trigger wear levelling of the slots, `cache` and `userdata`, as writes to the inactive slot already do.
- **Updates still write the table.** `ubiupdatevol` changes it when it starts and when it ends, for each volume of the inactive slot, with or without this switch. The open question in [buildroot.md](buildroot.md#writes-to-nand) is unchanged.

## Stage 1

Stage 1 mounts `userdata` read-only with `nosuid,nodev,noexec`, copies what it needs into the RAM overlay and unmounts it. This holds for every image. Compared with the earlier version:

- Each file from the TECHO5 and Fire OS folders must be a plain file, not a link, of at most 64 KiB. A folder on its path may be a link only if the resolved path stays inside `userdata`.
- Under `/data/opendot` no link is followed.
- Three more files are imported to `/etc/opendot/`: `name` (up to 64 bytes, mode 0644), `satellite.args` (4096, 0600) and `room-temp.conf` (4096, 0644), beside `api.key` (256, 0600) and `ha-ca.pem` (65536, 0600). A file that is empty, too large, a link, not a plain file, or writable by group or others is skipped and logged.

Stage 1 checks form, not meaning. Each program must still validate what it reads.

Only an image built with the switch carries `/etc/opendot/writable-data`. In it:

- When both slots keep failing and the image has its own Wi-Fi configuration and `authorized_keys`, stage 1 does not touch `userdata` and writes `/etc/opendot/data-skipped`, so that a volume that hangs or crashes the kernel cannot lock the owner out.
- When the unmount fails, stage 1 detaches the mount and leaves the volume alone for this boot instead of resetting.

**How long the escape takes.** A stage 1 that hangs is reset by the watchdog after about 210 s. The skip needs six failed boots, so about 21 minutes, and the unit must stay powered: a power cut clears the count. U-Boot switches slots after three.

## The mount

`S42opendot-data` runs after `S41wifi`. A background worker does the mount and the boot waits at most 10 s for it, so a volume that hangs costs 10 s and not the boot. A worker that finishes after that makes the volume read-only again at once. Until then `/data` can be writable for a moment while the state is `pending`, so a program must go by the state, not by the mount.

1. Mount read-only with `nosuid,nodev,noexec,nosymfollow,noatime`. A read-only mount of an empty volume fails; a read-write one would format it.
2. Check the guard text, the fail count, `ro_mode`, the volume's update marker, `corrupted` and type, and that 16 MiB are free.
3. Remount read-write. A failed remount is not tried again.
4. Run `opendot-data-save --prepare`, which creates `/data/opendot` (0700, root) if it is missing, checks its owner and mode, and syncs it. A temporary file left by a power cut is replaced by the next save of the same name.

If the mount fails, an empty read-only tmpfs covers `/data`, so a program that writes anyway gets an error and does not fill the RAM overlay.

`S42opendot-data stop` makes the volume read-only for the rest of the boot. It waits about 3 s for a save in progress and returns an error if the volume is still writable or if the remount hangs.

## Saving a file

`opendot-data-save NAME` replaces `/data/opendot/NAME` with its standard input. It accepts only these names:

| Name | Limit | Mode |
|---|---|---|
| `name` | 64 bytes | 0644 |
| `satellite.args` | 4096 | 0600 |
| `room-temp.conf` | 4096 | 0644 |
| `ha-ca.pem` | 65536 | 0600 |
| `api.key` | 256 | 0600 |

It takes a lock, writes `.NAME.new`, syncs it, reads it back, renames it over the old file and syncs the folder. After a power cut the file is either the complete old one or the complete new one. The previous contents are not kept. When the new contents equal the stored ones it writes nothing.

It refuses to write unless `/data` is the UBIFS volume `userdata` mounted read-write and 16 MiB remain free.

| Exit code | Meaning |
|---|---|
| 0 | saved, or already stored |
| 1 | other error; after an error from the last sync either complete version may survive |
| 2 | unknown name, empty or too large input, wrong usage |
| 3 | `/data` is not writable in this boot, or too little space |
| 4 | another save held the lock for 5 s |

`opendot-data-save --check` tells whether a save could work now, without writing.

The program is the crate `datastore/`, `MIT OR Apache-2.0`. It uses no code from other projects.

## Building

```sh
OPENDOT_WRITABLE_DATA=1 tools/build-image.sh linux-dirclean
OPENDOT_WRITABLE_DATA=1 tools/build-image.sh
```

- `linux-dirclean` is needed whenever the switch changes in an existing output folder. `post-image.sh` stops the build when the kernel does not match the switch.
- `local/wpa_supplicant.conf` and `local/authorized_keys` must exist. They go into the image, so it is private to one home and must not be published. They are the way in when `userdata` cannot be read, so build a new image after the network or the key changes. They do not help against a wrong profile stored in `userdata`, which has priority ([limits](#limits)).
- The stock-loader build is refused: its `ubi0` is read-only.
- Both slots need an image built with the switch before the skip rule covers both.

## Integration

**All callers.** A failed or refused save must not stop the program: keep the value in RAM, say that it will not survive a restart, and do not retry in a loop. Save only when a value changed, and wait for a pause in the changes (for example 30 s for a slider), because each save costs several flash pages. The caller's tests should cover both.

**Improv Wi-Fi.** `peripherals` has its own store with a previous generation and a digest, which already refuses a `/data` that is not the read-write UBIFS root of `ubi0:userdata`. It can keep it.
1. Treat any state other than `persistent` as "cannot save", before the trial of a new network starts.
2. Require 16 MiB of free space, as the helper does. The store does not check it today; its files are at most 512 bytes each.
3. Start its service after `S42opendot-data`. The store and the helper use separate locks and separate names, so they may run at the same time.
4. Stage 1 already loads the saved profile in the next boot.

**Satellite settings.** Write `name` and `satellite.args` with `opendot-data-save`; stage 1 puts them in `/etc/opendot/` in the next boot. For a change that applies at once, also update the running copy. A branch that adds its own import of these files to stage 1 must drop it in favour of this one. The satellite must check its arguments against a list of allowed options, since anyone who can write `userdata` controls that file.

**Room temperature calibration.** Write `room-temp.conf` with `opendot-data-save` and read `/etc/opendot/room-temp.conf` at start. A missing or invalid file means the built-in calibration.

**Updates.** Before the first write of an update:
1. run `S42opendot-data stop`; go on when it fails, but log it. A mount that hung can then still finish during the update and write to `userdata` for a moment, never to another volume;
2. check that `/sys/class/ubi/ubi0/ro_mode` is 0. After a write error in any volume, `userdata` included, UBI makes the whole NAND read-only until the next start, and the update would fail halfway with `EROFS`.

`/data` then stays read-only until the restart, also when the update fails.

**Before the first image with the switch.** Back up the contents of `userdata`. A kernel 6.12 replays and rewrites its journal, and the kernels of TECHO5 and Fire OS have not been seen mounting it afterwards.

## Limits

- **A volume that hangs or crashes stage 1 cannot be repaired from OpenDot.** The skip rule brings the unit up with Wi-Fi and SSH from the image, but only for that boot: after 600 s with network, or after a power cut, the count is cleared and the next start needs about 21 minutes again. In such a boot the guard text is `cache`, so an update is refused, and no boot of this kernel can wipe `/dev/ubi0_12`. The repair needs TECHO5, Fire OS or USB. This risk exists without the switch too, but there no skip rule applies and OpenDot does not write the volume.
- **A wrong but valid Wi-Fi profile** in `userdata` replaces the one of the image, as in every OpenDot image. If its network does not exist, the unit runs without network: the watchdog restarts it only when a network that was up is lost, so neither a restart nor the skip rule helps. Only an access point with the stored network's name and password, or USB, reaches the unit then. A program that stores a profile must test the network first, as Improv does.
- **Torn pages.** The lab can also cut a write so that the data is complete but its ECC is not. UBIFS then sometimes cannot mount the volume again (`EBADMSG`), and a boot gets the empty `/data`. No program can prevent this. Whether the real chip produces this state is not known. The boot, Wi-Fi from the image, SSH and updates still work; the saved settings and those of TECHO5 would be lost.
- **The way back.** TECHO5 needs `userdata`. Do not enable the switch on a unit whose way back is TECHO5 until step 7 below has passed.
- **A skipped `userdata`** also means a new SSH host key and no `wlan-mac` in that boot.
- **The free-space floor** holds for the helper and at the mount. Other root programs can fill the volume; UBIFS' own reserve does not apply to root. The next boot then keeps `/data` read-only and says how much is free.
- **Obstacles under a saved name.** Anything but a plain file with one link at `NAME` or `.NAME.new` (a folder, a symlink, a hard link) makes every save of that name fail with code 1. The helper does not remove them; delete them by hand.
- **Read-back** compares the page cache, not the flash. Bad blocks are left to UBI.
- **A stuck volume.** If the first mount hangs in the kernel, a later `sync()` can hang too. An orderly restart may then end by the watchdog and lose a pending `reboot try-<slot>`.
- **Security.** `userdata` is not signed. As before, whoever can write it can add an SSH key or a Wi-Fi network.

## Tests

- [`tools/userdata-guard-qemu/`](../tools/userdata-guard-qemu/README.md): the guard with the option on, power cuts during saves and mounts, and full boots of stage 1 and the Buildroot system with healthy, damaged, full and hostile volumes.
- [`tools/ubi-guard-qemu/`](../tools/ubi-guard-qemu/README.md): the guard with the option off.
- `tools/test-rootfs-binding.sh init`: the imports and the skip rule of stage 1.
- `cargo test -p opendot-datastore`, `tools/test-linux-inputs.sh` and `tools/test-agent-image-https.sh`: the helper and the build switch.

## Bench checklist

For a unit that can be restored over USB, after steps 0 to 7 in [buildroot.md](buildroot.md#writes-to-nand). No unit has USB at present, so this needs Jakub's approval first.

1. Back up `userdata` and read the backup back. Note `bad_peb_count` and the erase counters.
2. Install the image in one slot and start it as a trial: `opendot_guard` is `cache`, the state is `read-only: this is not a committed boot of a kernel that allows writes`. Commit and restart: the state is `persistent`.
3. `opendot-data-save name` with a new name. Restart: `/etc/opendot/name` has it. Compare the SHA-256 of TECHO5's files in `/data` with the backup.
4. Check that these fail: opening `/dev/ubi0_12`, `uboot_*` and the running slot for writing, and any `/dev/mtdN` for writing.
5. Dump the raw partition from the RAM flasher before and after step 3 and compare it block by block: the volume table and `uboot_*` keep their contents and places.
6. Save in a loop and cut the power at least 20 times. Each time the unit starts from cold, BL2 loads U-Boot, `/data` mounts, and the file is one of the complete versions.
7. Boot TECHO5, and Fire OS if it is still installed, after 6.12 has written the volume. Both mount it, and their settings and Wi-Fi work. Then boot OpenDot again.
8. Fill `/data` to under 16 MiB free: a save returns 3; after a restart the state is `read-only: only N KiB are free`, and Wi-Fi, SSH and an update still work. Delete the filler from TECHO5.
9. Run an update while a program saves in a loop: `stop` succeeds, the update installs, the trial starts and is committed.
10. Leave it running for a week with a save every hour. The kernel log has no UBI, UBIFS or SPI-NAND error, and `bad_peb_count` has not grown.
