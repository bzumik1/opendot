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
| Both slots keep failing (reason `both-failing` or fail count 6 or more) and the image has its own Wi-Fi and SSH configuration | stage 1 does not mount `userdata`; empty read-only tmpfs. Once the system is up, `S42opendot-data` tries the mount once, under a marker |
| The marker says that `userdata` did not mount, and the image has its own Wi-Fi and SSH configuration | `userdata` is not mounted at all, in this boot and in every later one, until a mount succeeds; empty read-only tmpfs |

In each of these boots Wi-Fi and SSH start without `/data`, provided the image has its own configuration. [A volume that does not mount](#a-volume-that-does-not-mount) describes the last two rows. Updates work in committed boots only, as before. `/etc/init.d/S42opendot-data status` prints the state, which is also in `/run/opendot/data-state` and in the kernel log:

- `persistent`: writable.
- `read-only: <reason>`: saved settings can be read, nothing can be saved in this boot.
- `unavailable: <reason>`: `/data` is empty.
- `pending`: the mount is still running.
- `persistent: did not stop`: `stop` could not make it read-only, or a worker that finished too late could not, because a program kept a file open for writing.

The state is not updated when a write error makes UBIFS read-only later in the boot. A save then fails, and `stop` reports `read-only: a write failed`.

After an update the new system runs as a trial, so its `/data` stays read-only until the first restart after `bootctl commit`.

## Kernel

`CONFIG_MTD_UBI_OPENDOT_GUARD_USERDATA` extends the [write guard](buildroot.md#writes-to-nand) (patch `0018`). It has no default and only `buildroot/board/cannoli/writable-data/linux.fragment` sets it. In a committed boot `/sys/class/ubi/opendot_guard` then reads `cache boot_b system_b userdata` (or the slot `a` names), and the UBI functions that UBIFS uses inside the kernel may write, map, unmap, change and erase blocks of the volume named `userdata`. In a trial and in any boot that is not committed the text is that of the kernel without the option, and nothing writes `userdata`.

With the option, the atomic change of eraseblock 2 of `cache` is allowed in every boot with a valid slot, beside eraseblocks 0 and 1 of the A/B record. The [marker](#a-volume-that-does-not-mount) lives there.

What stays refused in every boot, with the option on:

- every write of a program to `userdata`: `ubiupdatevol`, the atomic change, the map request and the direct write through `/dev/ubi0_12` fail with `EPERM`. Only UBIFS puts data into `userdata`;
- opening `/dev/ubi0_12` for writing while UBIFS has the volume mounted, read-only or read-write (`EBUSY`);
- `uboot_*`, the running slot, `tee*`, `scp_*`, `mcupm_*`, `idme_nand`, `persist` and `misc`;
- creating, removing, resizing and renaming volumes, attaching and detaching;
- opening any `/dev/mtdN` for writing.

One thing a program may do in a committed boot: erase or unmap eraseblocks of `userdata` while it is not mounted. This is how `S42opendot-data wipe userdata` empties a volume whose file system no longer mounts; UBIFS formats an empty volume at the next read-write mount. An erase removes data and cannot plant any, and root can delete every file of a mounted `/data` anyway. Until this change the character device could not be opened for writing at all, which left no way to repair such a volume from OpenDot.

The guard protects against mistakes, not against a hostile root, as before.

### Does writing `userdata` touch the volume table?

No. This matters because a power cut while the volume table is written leaves a state that Amazon's BL2 may not accept, and then only USB could repair the unit ([buildroot.md](buildroot.md#writes-to-nand), step 7).

In Linux 6.12.120 the table is written by two functions:

| Function | Called from | Operation |
|---|---|---|
| `ubi_change_vtbl_record()` | `upd.c` `set_update_marker()`, `clear_update_marker()` | `ubiupdatevol` through the volume's character device; the guard refuses it for every volume |
| | `vmt.c` create, remove, resize | volume ioctls |
| | `build.c` `autoresize()` | attach, for a volume with the auto-resize flag |
| `ubi_vtbl_rename_volumes()` | `vmt.c` `ubi_rename_volumes()` | rename ioctl |

`create_vtbl()` also writes it, only at attach, for an empty flash or when one of the two copies is damaged. `ubi_start_leb_change()`, the atomic change, does not set the update marker.

UBIFS (`fs/ubifs/`) calls only `ubi_open_volume*()`, `ubi_close_volume()`, `ubi_get_device_info()`, `ubi_get_volume_info()`, `ubi_is_mapped()`, `ubi_leb_read()`, `ubi_leb_write()`, `ubi_leb_change()`, `ubi_leb_map()`, `ubi_leb_unmap()` and `ubi_sync()`. None of them reaches either function. UBIFS keeps its size, its free space and its clean or dirty state in its own superblock and master node inside the volume. The option also adds no way in: the guard refuses the volume operations, and the volume update of every volume before the update marker is set. The erase and unmap requests that the option allows for `userdata` change the mapping of single eraseblocks, as UBIFS does, and never the table.

The lab checks the same at run time. It compares the contents and the physical places of both table copies before and after each case and counts the flash operations on them.

What remains with BL2:

- **More block traffic.** Writing makes UBI erase, program and move blocks. A power cut can leave a torn block, or two copies of one block, of `userdata`. BL2 scans the same UBI for `uboot_*`. TECHO5 and Fire OS write `userdata` on this UBI all the time, so BL2 meets such states on the stock system too, but this was not tested against BL2.
- **Places of other blocks.** The guard still never moves blocks of `uboot_*` or of the table. A write to `userdata` can trigger wear levelling of the slots, `cache` and `userdata`, as writes to the inactive slot already do.
- **Updates.** A guarded kernel no longer lets an update write the table: the volume update is refused and the slot volumes are written with atomic eraseblock changes ([the decision](ota-preseal-fixes.md#the-layout-volume-guard)).

## Stage 1

Stage 1 mounts `userdata` read-only with `nosuid,nodev,noexec`, copies what it needs into the RAM overlay and unmounts it. This holds for every image. Compared with the earlier version:

- Each file from the TECHO5 and Fire OS folders must be a plain file, not a link, of at most 64 KiB. A folder on its path may be a link only if the resolved path stays inside `userdata`.
- Under `/data/opendot` no link is followed.
- Three more files are imported to `/etc/opendot/`: `name` (up to 64 bytes, mode 0644), `satellite.args` (4096, 0600) and `room-temp.conf` (4096, 0644), beside `api.key` (256, 0600) and `ha-ca.pem` (65536, 0600). A file that is empty, too large, a link, not a plain file, or writable by group or others is skipped and logged.

Stage 1 checks form, not meaning. Each program must still validate what it reads.

Only an image built with the switch carries `/etc/opendot/writable-data`. In it:

- When the marker is set, or both slots keep failing, and the image has its own Wi-Fi configuration and `authorized_keys`, stage 1 does not touch `userdata` and writes the reason (`marked` or `failing`) to `/etc/opendot/data-skipped`, so that a volume that hangs or crashes the kernel cannot lock the owner out.
- When the unmount fails, stage 1 detaches the mount, writes `busy` there and leaves the volume alone for this boot instead of resetting.
- A Wi-Fi configuration that a later source replaces is kept as `/etc/wpa_supplicant/fallback.conf`: the image's own when TECHO5's or Fire OS's replaces it, and the one in use when the saved OpenDot profile replaces it. `S41wifi` adds its networks after the chosen ones, each with a priority below every chosen network, so a stored profile whose network does not exist no longer leaves the unit without network when an older configuration still works. A fallback network whose block does not end, or that is not a plain station network (`mode` other than 0, `disabled=2`), is left out, and when `wpa_supplicant` does not start with the fallback networks, `S41wifi` starts it again with the chosen configuration alone.

**How long the escape takes.** A stage 1 that hangs is reset by the watchdog after about 210 s. The skip needs six failed boots, so about 21 minutes, and the unit must stay powered: a power cut clears the count. U-Boot switches slots after three. With the marker this is paid once, not after every restart.

## The mount

`S42opendot-data` runs after `S41wifi`. A background worker does the mount and the boot waits at most 10 s for it, so a volume that hangs costs 10 s and not the boot. A worker that finishes after that makes the volume read-only again at once. Until then `/data` can be writable for a moment while the state is `pending`, so a program must go by the state, not by the mount.

1. Mount read-only with `nosuid,nodev,noexec,nosymfollow,noatime`. A read-only mount of an empty volume fails; a read-write one would format it.
2. Check the guard text, the fail count, `ro_mode`, the volume's update marker, `corrupted` and type, and that 16 MiB are free.
3. Remount read-write. A failed remount is not tried again.
4. Run `opendot-data-save --prepare`, which creates `/data/opendot` (0700, root) if it is missing, checks its owner and mode, and syncs it. A temporary file left by a power cut is replaced by the next save of the same name.

If the mount fails, an empty read-only tmpfs covers `/data`, so a program that writes anyway gets an error and does not fill the RAM overlay.

`S42opendot-data stop` makes the volume read-only for the rest of the boot. It waits up to 5 s for a mount that is still in progress, then about 3 s for a save in progress, and returns an error if the volume is still writable or if the remount hangs.

## A volume that does not mount

A `userdata` whose mount hangs or crashes the kernel stops stage 1, and the watchdog restarts the unit. The image's own Wi-Fi and SSH configuration is the way in then, so everything in this section applies only to an image that has both.

**The marker.** Eraseblock 2 of `cache` holds a 64-byte record, `opendot-data-skip 1 probing` when set. `opendot-data-save --skip-marker set|clear|show` writes and reads it with one atomic change, so a power cut leaves the old or the new record. Stage 1 reads it before it touches `userdata`. A blank, torn or unknown record counts as not set.

**How it gets set.** In the boot after six failed ones, stage 1 leaves `userdata` alone and the system comes up. `S42opendot-data` then sets the marker and only after that tries a read-only mount, outside `/data`:

- the mount and the unmount succeed: the marker is cleared, and the next boot uses `userdata` again;
- the mount fails, hangs or crashes the kernel, or the power is cut: the marker stays.

**While it is set.** No boot mounts `userdata`: not stage 1, not `S42opendot-data`, not `S45opendot-ota` ([H-2](ota-preseal-fixes.md#h-2-the-ota-keys-and-the-data-mount)). The state is `unavailable: userdata is marked as not mounting`. The unit starts in normal time with the image's settings, the fail count clears after 600 s with network as usual, and the following boots are ordinary committed boots: `opendot_guard` names the inactive slot, so the kernel would let an installer write it. No update runs in this state all the same (*Updates in this state*, below).

**Leaving it.** Over SSH:

- `S42opendot-data retry` tries the read-only mount again, for at most 10 s, and clears the marker when it works. Use it when the cause was outside the volume.
- `S42opendot-data wipe userdata` erases every eraseblock of `userdata`, lets UBIFS format the empty volume, unmounts it and clears the marker. It runs only in a boot that skipped `userdata` for the marker and whose guard text allows `userdata` (a committed boot), not after a `retry` that worked in the same boot, and takes at most 300 s. If it is interrupted, the marker is still set and the command can be repeated. **It destroys everything on `userdata`**: the settings of OpenDot, the OTA enrolment, and the data of TECHO5 and Fire OS. On a unit whose way back is TECHO5 that is a change to the way back and needs Jakub's approval; no agent runs it on its own.
- A volume that fails quickly instead of hanging never sets the marker by itself; the boots just get the empty `/data`. To empty such a volume, run `opendot-data-save --skip-marker set`, restart, and wipe in the next committed boot.

After either command the next boot mounts `userdata` again. The state of the running boot does not change.

**Updates in this state.** There are none until the marker is gone. The kernel allows writes to the inactive slot in a committed boot whatever the marker says, but everything that installs needs the enrolment, and the enrolment is stored only on `userdata`: `S45opendot-ota` copies it from `/data` at boot. Without it the controller's install key is not in `authorized_keys`, `opendot-ubi-install --receive` ends at the missing `/etc/opendot/approver.pub` before it reads a package, and the update service, which starts and commits every trial, does not run. The trial boot of an install made by hand would skip `userdata` too and go back to the old slot. So the order is: `retry` or `wipe userdata` over SSH with the key of the image, restart; after a wipe write the enrolment into `/data/opendot/ota/` again while the state is `persistent` ([ota-keys.md](ota-keys.md) of the update branches describes the files) and restart once more; then update. The unit stays reachable and on its old slot all the time.

**What the marker does not cover.**

- An image without its own Wi-Fi configuration and `authorized_keys` never skips `userdata`: without the volume it would have no network. It behaves as before, so a volume that hangs stops every boot of such an image.
- Both slots need an image with this logic. A slot with an older image mounts `userdata` in stage 1 regardless of the marker.
- A boot with reason `both-failing` has the guard text `cache`: the marker can be written there, an update and the wipe cannot. They wait for the committed boot that follows.
- The first hang still costs the six failed boots, about 21 minutes with power.
- A volume that mounts read-only and crashes the kernel only at the change to read-write never sets the marker. The boot after the crash has a fail count and keeps `/data` read-only, the count clears, and the boot after that crashes again. The unit is reachable in every second boot; set the marker by hand there (`opendot-data-save --skip-marker set`), restart and wipe.
- A healthy volume can stay marked: when the power is cut during the single try, or when the marker cannot be cleared because another program holds `cache` at that moment. `retry` clears it.
- `retry` and `wipe` do their work in a background process. If that process is killed, later calls answer `a try is still running` until the next restart. The marker is still set then, so nothing is lost but time.
- `S42opendot-data stop` does not wait for a `retry` or a wipe that is running.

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

Two more commands serve [a volume that does not mount](#a-volume-that-does-not-mount); `S42opendot-data` calls them, and neither needs `/data`:

- `opendot-data-save --skip-marker set|clear|show` writes or reads the marker in `cache`; `show` prints `probing` or `none`.
- `opendot-data-save --wipe-userdata` erases every eraseblock of the volume named `userdata` and prints `erased N`. It fails with `EBUSY` while the volume is mounted and with `EPERM` outside a committed boot.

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
- `sh tools/check-observer-image.sh out/build 0 0 0 1 0 1` checks such an image, here one that also has the OTA components. The seventh argument is the switch. With 1 the check requires `opendot-data-save`, `S42opendot-data`, the marker `/etc/opendot/writable-data` and the notice file, all owned by root with fixed modes, and compares them with the source and the build output. With 0, the default, it refuses all four. The script reads the root file system only. `post-image.sh` checks the kernel guard for `userdata` and `post-build.sh` the fallback Wi-Fi and SSH files, both during the build.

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

The installer does both, and the guard parsers accept the text with ` userdata` ([ota-preseal-fixes.md](ota-preseal-fixes.md#applying-the-patches), whose patches are applied in this tree). Case `s9` of the [device lab](ota-device-lab.md) updates in both directions while a program saves without a pause.

**Before the first image with the switch.** Back up the contents of `userdata`. A kernel 6.12 replays and rewrites its journal, and the kernels of TECHO5 and Fire OS have not been seen mounting it afterwards.

## Limits

- **A volume that hangs or crashes stage 1** costs about 21 minutes once and is then skipped until a mount succeeds ([above](#a-volume-that-does-not-mount)). The repair from OpenDot is the wipe, which loses the contents; keeping them needs TECHO5, Fire OS or USB. A kernel crash during the single try in `S42opendot-data` restarts the unit once more. An image without its own Wi-Fi and SSH configuration, and an image without the switch, have no skip rule at all.
- **A wrong but valid Wi-Fi profile** in `userdata` still has priority over the one of the image, as in every OpenDot image. The configurations it replaces stay as fallback networks, so the unit joins the image's network when the stored one does not exist. Two cases remain: an image without its own configuration has nothing to fall back to, and a stored network that exists but leads nowhere (a guest network, a captive portal) is joined first; the watchdog restarts the unit only when a network that was up is lost. The fallback networks bring one new case: when the chosen network is not there at the moment of the start (after a power cut the access points come back in any order) and an older one is, the unit joins the older one and stays on it while that link holds, where before it would have waited for the chosen network. If the older network leads nowhere, the unit is out of reach until that link drops or the unit restarts. A program that stores a profile must test the network first, as Improv does, and Improv saves only while the state is `persistent`.
- **Torn pages.** The lab can also cut a write so that the data is complete but its ECC is not. UBIFS then sometimes cannot mount the volume again (`EBADMSG`), and a boot gets the empty `/data`. No program can prevent this. Whether the real chip produces this state is not known. The boot, Wi-Fi from the image and SSH still work; the saved settings, the OTA enrolment and the settings of TECHO5 would be lost, and updates need the enrolment written again.
- **The way back.** TECHO5 needs `userdata`. Do not enable the switch on a unit whose way back is TECHO5 until step 7 below has passed.
- **A skipped `userdata`** also means a new SSH host key and no `wlan-mac` in that boot.
- **The free-space floor** holds for the helper and at the mount. Other root programs can fill the volume; UBIFS' own reserve does not apply to root. The next boot then keeps `/data` read-only and says how much is free.
- **Obstacles under a saved name.** Anything but a plain file with one link at `NAME` or `.NAME.new` (a folder, a symlink, a hard link) makes every save of that name fail with code 1. The helper does not remove them; delete them by hand.
- **Read-back** compares the page cache, not the flash. Bad blocks are left to UBI.
- **A stuck volume.** If the first mount hangs in the kernel, a later `sync()` can hang too. An orderly restart may then end by the watchdog and lose a pending `reboot try-<slot>`.
- **Security.** `userdata` is not signed. As before, whoever can write it can add an SSH key or a Wi-Fi network.

## Tests

- [`tools/userdata-guard-qemu/`](../tools/userdata-guard-qemu/README.md): the guard with the option on (what a program may and may not do to `userdata` in each kind of boot, the wipe followed by a format), power cuts during saves and mounts, and full boots of stage 1 and the Buildroot system with healthy, damaged, full and hostile volumes, with the marker set by six failed boots, kept by a hanging and by an unmountable volume, and cleared by the wipe.
- [`tools/ubi-guard-qemu/`](../tools/ubi-guard-qemu/README.md): the guard with the option off.
- `tools/test-rootfs-binding.sh init`: the imports, the marker and the skip rule of stage 1, and the fallback Wi-Fi configuration.
- `tools/test-wifi-fallback.sh`: how `S41wifi` adds the fallback networks.
- `cargo test -p opendot-datastore`, `tools/test-linux-inputs.sh` and `tools/test-agent-image-https.sh`: the helper, the marker record, the erase loop and the build switch.

## Bench checklist

For a unit that can be restored over USB, after steps 0 to 7 in [buildroot.md](buildroot.md#writes-to-nand). No unit has USB at present, so this needs Jakub's approval first.

1. Back up `userdata` and read the backup back. Note `bad_peb_count` and the erase counters.
2. Install the image in one slot and start it as a trial: `opendot_guard` is `cache`, the state is `read-only: this is not a committed boot of a kernel that allows writes`. Commit and restart: the state is `persistent`.
3. `opendot-data-save name` with a new name. Restart: `/etc/opendot/name` has it. Compare the SHA-256 of TECHO5's files in `/data` with the backup.
4. Check that these fail: opening `/dev/ubi0_12` for writing while `/data` is mounted (`EBUSY`), `ubiupdatevol` on any volume (`EPERM`, `upd_marker` stays 0), an atomic change of `uboot_*` and of the running slot, and opening any `/dev/mtdN` for writing.
5. Dump the raw partition from the RAM flasher before and after step 3 and compare it block by block: the volume table and `uboot_*` keep their contents and places.
6. Save in a loop and cut the power at least 20 times. Each time the unit starts from cold, BL2 loads U-Boot, `/data` mounts, and the file is one of the complete versions.
7. Boot TECHO5, and Fire OS if it is still installed, after 6.12 has written the volume. Both mount it, and their settings and Wi-Fi work. Then boot OpenDot again.
8. Fill `/data` to under 16 MiB free: a save returns 3; after a restart the state is `read-only: only N KiB are free`, and Wi-Fi, SSH and an update still work. Delete the filler from TECHO5.
9. Run an update while a program saves in a loop: `stop` succeeds, the update installs, the trial starts and is committed.
10. Leave it running for a week with a save every hour. The kernel log has no UBI, UBIFS or SPI-NAND error, and `bad_peb_count` has not grown.
11. The marker, on a unit whose `userdata` may be lost: `opendot-data-save --skip-marker set`, restart. The state is `unavailable: userdata is marked as not mounting`, Wi-Fi and SSH come from the image, `S45opendot-ota` logs that the unit is not enrolled, and `opendot-ubi-install --receive` ends without reading its input. `S42opendot-data retry` clears the marker, a `wipe userdata` in the same boot is refused, and the next boot has `/data` and the update service again. Set the marker once more, restart, run `S42opendot-data wipe userdata`, restart: the state is `persistent` and `/data` holds only `opendot`. Write the enrolment into `/data/opendot/ota/` again, restart, and run one update to its commit.
