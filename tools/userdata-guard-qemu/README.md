# Writable userdata test (QEMU)

Tests the opt-in build described in [writable userdata](../../docs/writable-userdata.md) on an ARM64 QEMU `virt` machine with the RAM-backed NAND model `bootctl-ubi/lab/synthnand.c`. No network, no devices, no data from an Echo. It reuses the guest and the runner of [`tools/ubi-guard-qemu`](../ubi-guard-qemu/README.md).

## Run

    USERDATA_SNAPSHOT=DIR tools/userdata-guard-qemu/run.sh [-j N] [--only REGEX] [--list]

`run.sh` builds three kernels and the save helper, then runs both parts. Each part ends with a `RESULT PASS|FAIL` line and exits non-zero on any failure, missing case or unexpected console output.

| Variable | Meaning |
|---|---|
| `USERDATA_SNAPSHOT` | Buildroot result of a default image: a folder with `initramfs_inc_data` and `images/`. Only part 2 needs it |
| `USERDATA_OUT` | Output folder, by default `out/userdata-guard` |
| `USERDATA_HELPER` | Static ARM64 `opendot-data-save`; built with `cargo` when unset |
| `GUARD_TARBALL`, `GUARD_LOCK`, `GUARD_JOBS` | As in `tools/ubi-guard-qemu` |

The kernels: `userdata` has the option on, `unguarded` has no patch, and `system` is `userdata` plus the drivers stage 1 needs in QEMU.

## Part 1: guard and saves (`userdata_test.py`, 106 cases)

- **The inherited guard cases with the option on.** The same operations on all 17 volumes as in `tools/ubi-guard-qemu`, for every combination of slot, trial and boot reason. The expected text ends with ` userdata` in committed boots only. On `userdata` VOLUP, EBCH, EBMAP and the direct write fail with `EPERM` in every boot, without a flash write; EBER and EBUNMAP work in committed boots and are refused in the others. `cache` accepts EBCH on LEB 2 too. All other expectations are those of the option off.
- **`R.*`.** In a committed boot UBIFS mounts read-write and a save survives a restart. In a trial and a fallback boot the read-write mount and remount fail with `EPERM` without a flash write. A foreign or empty volume does not mount read-only and is not changed. `R.wipe.committed`: a program erases every eraseblock of the unmounted volume, UBIFS formats it at the read-write mount, and a file written then is there after the next mount. `R.wipe.trial`: the same erase is refused in a trial and the old file system still mounts. The `R.*`, `W.*` and `N.*` steps also change an eraseblock of `boot_b` with the atomic change that an installer uses, next to the mounted `userdata`.
- **`N.unguarded`.** On the kernel without the patch the same writes to protected volumes succeed and the volume table changes, so the checks can fail. Only `userdata` itself is refused there too, because the mounted UBIFS holds it (`EBUSY`, on the guarded kernel as well); what the guard refuses on the unmounted volume is shown by the inherited cases.
- **`W.*`.** A write error once and for good, and a full volume: the stored file stays complete, and a full volume does not stop an update of the inactive slot. After a lasting error UBI is read-only until the next boot.
- **`K.*`.** The helper is killed 200 times at random moments. The file is always one complete version.
- **`P.cut.*`.** 12 chains of 20 boots. Each boot loses power at a random flash operation during the remount or a save, with the operation not done, partly done or done. The next boot must mount the volume and find a complete version, at least as new as the last acknowledged save.
- **`P.parity.*`.** 4 chains of 10 cuts that leave a page whose data is complete and whose ECC is not. UBIFS may refuse to mount such a volume; the case counts how often, and requires that UBI, the other volumes and the volume table are intact.

Every case compares the contents and places of both volume table copies.

## Part 2: whole boots (`system_test.py`, 35 cases)

Boots the real stage 1, with the real root file system from the snapshot and the files of the opt-in build added. The probes `S41zlab` and `S99zlab`, `lab-probe.c` and `lab-change.c` report from inside; every boot tries a volume update of the inactive system volume (refused) and an atomic change of one of its eraseblocks (written in a committed boot).

- **`ok.*`.** The first boot saves settings, the next one finds them in `/etc/opendot/`; clean power-off; slot B; after a failed trial; `stop`.
- **`stop.*`.** `stop` while another program writes for 2 s (it waits and succeeds), for 60 s (it fails and says so) and after a write error (already read-only).
- **`ro.*`.** Trial, fallback, a fail count of 1 and a missing one: `/data` is read-only.
- **`bad.*`.** Volume missing, empty, foreign, with a damaged superblock, master node or log, after an interrupted update, full, hanging (a worker that is released later must leave the volume read-only, also after a `stop` that gave up), and with a write error at the remount: the boot still ends in a system with its Wi-Fi configuration and SSH keys that can write the inactive slot.
- **`skip.*`.** The rule for units that keep failing, and that it does not apply when the image has no access of its own. With reason `both-failing` and after six failed boots a healthy volume is tried once and the next boot uses it again; a hanging and an unmountable volume keep the marker, and the next boot skips them at once (the hang is a parked read of a data page of `userdata`, `arm park read` of the NAND model); `wipe userdata` empties a marked volume, the next boot is `persistent`, and it refuses to run without the marker.
- **`reset.no_access`.** Without any Wi-Fi configuration stage 1 resets, as before.
- **`hostile.*`.** Links, devices and oversized files in `userdata`.
- **`off.image`.** An image without the switch on the same volume.
- **`cut.remount`.** Eight power cuts during the mount in a real boot.

There is no radio in the guest: "Wi-Fi and SSH" means that the configuration and keys are in place and that `init` starts the services.

## Not covered

Real NAND and its page behaviour in a power cut, BL2, the kernels of TECHO5 and Fire OS on a volume written by 6.12, long wear, UBI bad blocks, the real watchdog, and a complete image built by `OPENDOT_WRITABLE_DATA=1 tools/build-image.sh`: part 2 adds the files to a default image instead.
