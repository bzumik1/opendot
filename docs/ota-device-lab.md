# Lab for updates on a real Echo

`bootctl-ubi/lab/cannoli/` tests the [device side](ota-device.md) without an Echo. The three programs of the image (`opendot-ubi-install`, `opendot-ota-control`, `opendot-ota-restart`) are built with the release profile and the feature `cannoli-install`, exactly as Buildroot builds them, and run on Linux 6.12.120 in QEMU. The controller runs on the host with an enrolment made by the documented commands. It reaches the guest with the real OpenSSH client, two pinned Dropbear logins and no simulation option.

## Running it

The kernel needs the write guard, patch `0018` of this repository. Build it once, with the archive that Buildroot downloads:

```sh
sh bootctl-ubi/lab/cannoli/build-kernel.sh linux-6.12.120.tar.xz [GUARD_PATCH]
```

The guest shares nine source files with the pair lab. Extract them once per checkout into `out/ubi-lab/transfer/`, and again after they change:

```sh
sh bootctl-ubi/lab/extract-transfer.sh . --head
```

Then set the inputs and run all cases, or name some of them:

```sh
export LAB_DROPBEAR_ROOT=... LAB_NET_IMAGE=... LAB_QEMU_IMAGE=...
sh bootctl-ubi/lab/cannoli/run.sh
sh bootctl-ubi/lab/cannoli/run.sh s1 s4
```

- `LAB_DROPBEAR_ROOT` is an unpacked Buildroot system of the Echo. The guest takes BusyBox, `ubiupdatevol`, Dropbear, musl and the boot script `S99opendot-boot` from it.
- `LAB_NET_IMAGE` is the kernel of the [pair lab](bootctl-ubi-lab.md). It has no guard and plays the parts that are not the running Linux: flashing over USB and the choice of U-Boot.
- `LAB_QEMU_IMAGE` is the container image with QEMU that the other labs use.
- `LAB_WRITER` selects the slot writer of the guest's installers: `leb-change` (the default, as in the image) or `volume-update`. `build-guest.sh` asks each built installer with `--writer` and stops when it disagrees. The [comparison of the two](ota-ebch-hardening.md#the-lab) is a lab of its own.
- `LAB_WRITABLE_DATA=1` builds the guest of an image with [writable userdata](writable-userdata.md): the real `S42opendot-data` and `opendot-data-save`, started before `S45opendot-ota`. All cases then allow `userdata` to change too, and `s9` runs in addition. It needs a kernel with the `userdata` option.
- `LAB_UBOOT_UPDATES=1` runs `s10` in addition. It needs a kernel with the `uboot` option.
- `LAB_GUARD_OPTIONS` names the options of the write guard that `build-kernel.sh` switches on: `userdata`, `uboot` (patch `0019`) or `"userdata uboot"`; none by default. Use a different `LAB_CANNOLI_OUT` for each kernel, and `LAB_CANNOLI_KERNEL` to run it.
- `LAB_CANNOLI_OUT` moves the output from `out/ubi-lab-cannoli`, `LAB_CANNOLI_KERNEL` names another kernel and `LAB_BLOCKS` sets the size of the system images in blocks of 4096 bytes (64 by default).

A run takes about eight minutes, because `s2` and `s8` wait for the real deadline of the supervisor. It prints one line per case and exits with an error when one fails.

## Cases

The host reads the synthetic NAND before and after the update and compares the contents of every volume, also of one that lost its data. Every case allows only the inactive slot and `cache` to change. "Nothing changed" below means that no volume changed, not even `cache`, and does not rely on a message of the program.

| Case | What happens | What must hold |
| --- | --- | --- |
| `s1` | Update from A (1.0) to B (1.1), trial, confirmation, then a plain restart | B is committed and starts with the reason `normal`. Only `boot_b`, `system_b` and `cache` changed. The guard names B before, only `cache` during the trial and A afterwards. |
| `s2` | The controller cannot reach the unit during the trial | The watchdog ends the trial between 285 s and 360 s after the start of the guest, the next boot is A with `trial-failed`, the job fails with `trial_failed` and a later update to 1.2 works. The installer refuses to run during the trial. |
| `s2b` | Power cut during the trial | The next boot is A with `normal`, the job fails with `trial_failed` and a later update works. |
| `s3` | The transfer is cut after 100000 bytes | The job fails with `transfer_unknown`, A keeps its contents and starts after a restart. No trial was ordered, so the controller does not block the version and the repeated update works without `allow-retry`. |
| `s4` | Wrong image | The controller refuses a damaged file and an unknown version. The installer refuses an unapproved build before it takes any data, and nothing changed. An approved build with one flipped byte is refused after the transfer, a trial of that slot is refused although the request names the current record, and A starts. |
| `s5` | Wrong keys | An unknown key, shell commands through either key, each key used for the other service, a wrong host key and a list signed by another approver are all refused. Nothing changed. |
| `s6` | Wrong board | On a board without the Cannoli names the installer and the control service refuse. On the Cannoli tree the lab installer refuses. Nothing changed. |
| `s7` | A second writer during a transfer | A second update, a control request and a second installer are refused as busy, and the first update finishes. |
| `s8` | The device tree of the trial describes a sound card and the kernel has none. The network and the agent work | The unit reports no reach and refuses the commit, the watchdog ends the trial between 285 s and 360 s, the next boot is A with `trial-failed` and the job fails with `trial_failed`. |
| `s9` | Only with `LAB_WRITABLE_DATA=1`. A program saves `/data/opendot/room-temp.conf` without a pause while 1.1 goes into B, while the power is cut at the first write of 1.2 into A, and while 1.2 goes into A again | The kernel log says `opendot-data: read-only: stopped` before the first write to the slot or the record, `userdata` does not change after that write, and after every restart the saved file is one whole version, at least as new as the last acknowledged save. `/data` is read-only in the trial and writable after the plain restart. |
| `s10` | Only with `LAB_UBOOT_UPDATES=1`. A system transfer and a loader transfer reach the installer together: 12 pairs at the same moment and 2 where the second starts once the first holds the volume, each opened with only its first bytes. Then 1.1 is requested while a loader transfer holds the volume, and a loader transfer is tried while 1.1 is being written | Each pair has exactly one writer, the other transfer is refused with `another writer holds the volume`, each kind wins at least once at the same moment, the holder keeps it in the other 2, and no volume changes. While the loader transfer holds the volume, the controller asks more than once and its status shows `device_refused:busy`; 1.1 waits and is then installed; the loader transfer during the update is refused. Only `boot_b`, `system_b` and `cache` changed |

## Results

On 22 December 2026 the eight cases of that time (without `s8`) passed in one run each on a local machine, first with the guard patch with the SHA-256 `c07ecf8f29b06e7643394afaec643c7a80f644816bdef65f539400e479c7c517` and then with its later version `c7d955be28754f48ec5091fb06bfe46e6ab70d5774113abaf9500f6600479439`, which also keeps wear levelling away from the volume table. If the patch changes again, build the kernel anew and repeat the run.

Later that day all nine cases, `s8` included, passed in one run on the integrated tree at commit `ee5b4544dc11392de2607c6222428168f235408c`, with the guard patch `c7d955be...` and the programs of that tree. `s8` and `s2` each ended by the watchdog 330 s after the start of the guest.

On 23 December 2026 the lab ran on the integrated tree with the final patch `0018` (`c8d2e3e93ceae44ab3c8e47da3743e005d0d1e9efc229e41d3d8a19471d52312`), the LEB writer and four kernels:

| Commit | Writable `/data` | Guard option for U-Boot | Result |
|---|---|---|---|
| `a2204c33` | no | off | 9 of 9 |
| `49199881` | no | on | 9 of 9 |
| `49199881` | yes | off | 10 of 10 with `s9` |
| `49199881` | yes | on | 10 of 10 with `s9` |

The first run of `s9` had failed for a real reason: the key bundle did not carry the mode of `opendot/`, so a unit enrolled as documented would have kept `/data` read-only. The [bundle](ota-keys.md) now sets it.

On 24 December 2026 `s10` passed at `4c7b3173`, whose device programs are those of `799b3ab6`, and a kernel with the `uboot` option: of the 12 pairs at the same moment the system update won 4 and the loader update 8. An earlier version of the case had failed because its own question for the state of the volume probably collided with the installer; the case now finds the holder without opening the volume. No case writes a complete U-Boot: that needs Amazon's BL2, which the lab does not have. The [U-Boot lab](uboot-wifi-ota.md) covers the writes of the loader with synthetic images.

- In `s2` the watchdog ended the unconfirmed trial 328 s and 329 s after the start of the guest and U-Boot's code chose A with `trial-failed`.
- `s1`, `s2`, `s2b`, `s3` and `s7` changed exactly `boot_b`, `system_b` and `cache`. So did the flipped image in `s4`. The controller's refusals in `s4` and the cases `s5` and `s6` changed no volume.
- With the first version `s1` also passed with a system image of 7831552 bytes (`LAB_BLOCKS=1912`), the size of the first image built with `OPENDOT_OTA=1`. The FIT stayed at 8192 bytes in every run.
- With the wrong host key in `s5` the job stays open and the Echo shows as unreachable. It does not turn into a failure by itself.

## What is simulated

- **NAND.** `synthnand` has the geometry of `mtd7` and the 17 volumes, not the timing or the wear of the chip.
- **U-Boot.** The C code of U-Boot that chooses the slot runs as a program in a separate guest, and the lab puts its answer into `/chosen`. No U-Boot runs. The restart reason that the kernel leaves in a register of the watchdog is not tested either: the lab reads the restart command from the console and keeps the register as a number. `opendot-ota-restart` runs, but the `reboot-mode` driver of the MT8519 does not.
- **Images.** The FITs and the systems are generated data. The guest checks their hashes as stage 1 does, but it does not boot them: every slot runs the same guest. FIT signatures are not covered here, see [fit-signatures.md](fit-signatures.md).
- **Kernel.** The configuration is the one of the labs with the guard switched on, not the one of the image. The machine is QEMU's `virt` with the Cannoli names added. The board without those names in `s6` runs the kernel without the guard, so there the refusal comes from the programs alone.
- **Supervisor.** `opendot-watchdogd` is the source of the image. A small shim replaces the hardware watchdog and the interface flags of `wlan0`, which is the renamed loopback device. The shim writes its caches back before it restarts the guest, which the hardware does not do. The agent, `wpa_supplicant` and `udhcpc` are stand-ins. The guest has no `/etc/init.d/rcK`, so stopping the services before a restart is not covered.
- **Fail count.** On the Echo the supervisor clears it in the watchdog driver. The lab clears its number itself.
- **Approval lists** are signed with OpenSSL by the lab. `tools/approve-package.sh` has its own tests.

The lab does not cover a restart that hangs, a power cut in the middle of a volume update on real flash, or the times on the Echo.
