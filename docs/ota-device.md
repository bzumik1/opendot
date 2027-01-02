# Updates on a real Echo

This page describes the path of an update to an OpenDot Echo (`cannoli`): Home Assistant, the controller, SSH, the installer on the Echo and the trial boot. It was tested only on an emulated board ([lab](#the-lab)). Nothing here has run on an Echo yet.

The states, the approvals and the Home Assistant side are the same as for the simulated devices in [ota-home-assistant.md](ota-home-assistant.md). The boot record and the trial rules are in [bootctl.md](bootctl.md), the keys in [ota-keys.md](ota-keys.md), and the place of the controller in [ota-controller-placement.md](ota-controller-placement.md).

## Parts on the Echo

| Part | What it does |
|---|---|
| `/etc/init.d/S45opendot-ota` | Reads the enrolment files from `userdata` (mounted read-only and unmounted again), installs the two SSH keys with their forced commands, starts the control service. A unit without the files is not enrolled and starts nothing |
| `/usr/bin/opendot-ubi-install --receive` | Forced command of the install key. Takes one approved FIT and SquashFS on standard input and writes them into the inactive slot |
| `/usr/bin/opendot-ota-control --serve` | The control service, root only, on `/run/opendot/ota-control.sock`. It signs statements, stores the approval list, starts a trial and commits it |
| `/usr/bin/opendot-ota-control --stdio` | Forced command of the control key. Passes one request to the service and one answer back |
| `/usr/sbin/opendot-ota-restart` | Stops the services and restarts, with `try-a` or `try-b` for a trial |
| `/usr/sbin/opendot-watchdogd` | The existing supervisor. It decides whether a trial is healthy and ends one that nobody confirms |

The programs are built from `bootctl-ubi` with the feature `cannoli-install`. The additional feature `volume-update-writer` selects the earlier writer, which uses volume updates and exists for comparison in the labs; `opendot-ubi-install --writer` prints `leb-change` or `volume-update`. The image build runs `tools/check-slot-writer.sh` on the installer it is about to copy and stops unless the answer is exactly `leb-change`, so an image never carries the earlier writer. The laboratory installer is the separate feature `lab-install`; a build with both does not compile, and the lab check for synthetic NAND is unchanged.

## What the installer checks before it writes

Every check below must pass, otherwise it writes nothing:

- the device tree names the Cannoli board;
- `mtd7` has the expected name, type, size, eraseblock and page size, and it carries `ubi0`;
- `ubi0` has exactly the 17 known volumes, each with its number, name, size and type;
- the [kernel guard](#the-kernel-guard) is present and allows exactly the two volumes of the other slot;
- the boot is no trial, its reason is `normal`, `trial-failed` or `trial-load-failed`, the running slot is the committed one, and U-Boot handed over a boot record sequence other than 0;
- the running pair, read back in full from NAND, is the build that booted;
- the offered build is in the list that the pinned approver signed, with its lengths and hashes.

It opens `cache` for exclusive writing first and keeps it open. UBI allows one writer per volume, so a second installer or the control service gets `busy`. It then marks the inactive slot not bootable in both record copies, empties `boot_` and `system_` of that slot one eraseblock at a time, writes the system and then the FIT with atomic eraseblock changes, the first eraseblock of the FIT last, reads both back in full and only then marks the slot bootable. It never starts a volume update, so it never rewrites UBI's volume table; [the reasons, the order and the tests](ota-ebch-hardening.md) have their own page. A slot volume with a pending update marker is refused. A cut at any point leaves the boot record and the contents of the running slot valid in the labs, which run on synthetic NAND. This says nothing about the other metadata of `ubi0`: any write can make UBI move eraseblocks, and an image with the older `volume-update` writer would also rewrite the volume table, which BL2 reads to find `uboot_a` and `uboot_b`. How Amazon's BL2 and the real chip behave after a cut has not been measured.

**No slot write on a unit without USB.** Until [checks 0 to 7](buildroot.md#writes-to-nand) and [H1 to H8](uboot-wifi-ota.md) have passed on a unit with the same BL2 and working USB recovery, no OpenDot slot is written on a unit without USB (panel decision H4b, [safety audit](ota-safety-audit.md)). This holds for the first update and for every later one.

It never creates, removes, resizes or renames a volume, never attaches or detaches UBI and never opens a raw MTD device for writing.

## The kernel guard

The kernel guard is patch `0018` of this repository. It allows the atomic change of the first two eraseblocks of `cache`, which hold the record, and writes to `boot_` and `system_` of the other slot when the boot is no trial and its reason is one of the three above. The file `/sys/class/ubi/opendot_guard` names the allowed volumes. The installer refuses when the file is missing or disagrees with the slot it wants to write, and the control service does not open `cache` for writing without it. An image built with `OPENDOT_OTA=1` for a kernel without the guard therefore runs but accepts no update.

## The first image

An update needs a running build that the approval list knows and a boot record that names it. A unit flashed by hand has neither, so the first flash over USB must prepare both:

1. Sign the FIT with the key that the loader of the unit enforces ([the choices](signing-ceremony.md#the-choices)) and make a package from the build with `tools/make-ota-package.sh`.
2. Approve the package as sequence 1 with `tools/approve-package.sh`.
3. Make the first boot record from the same system:

   ```sh
   opendot-ota-controller first-record system-cannoli-base.sqfs system-cannoli-base.manifest NEW_CACHE_IMAGE
   ```

   The file is 516096 bytes: two copies, slot A active and bootable, slot B not bootable, sequence 1.
4. Flash the signed FIT to `boot_a`, the SquashFS to `system_a`, `NEW_CACHE_IMAGE` to `cache` and the [enrolment files](ota-keys.md#first-enrolment) to `userdata`.

Flash exactly the files of the approved package. A FIT that was signed again or a rebuilt system has another hash, and the Echo then refuses every list because the list does not hold the running build.

Without a valid record U-Boot starts slot A with the reason `no-record`. The unit works, but it refuses updates. The control service has no command to make a first record, so that state needs USB again.

`boot_b` and `system_b` keep what they held. The record says that slot B is not bootable, so U-Boot does not start it. The first update overwrites both.

## Releasing an update

**No slot write on a unit without USB** until [checks 0 to 7](buildroot.md#writes-to-nand) and [H1 to H8](uboot-wifi-ota.md) have passed on a unit with the same BL2 and working USB recovery (panel decision H4b). No program checks this. Building, signing and running the labs is allowed.

1. Build the new image and make one package with **every** build that a unit still runs or keeps for a rollback, and the new one.
2. Approve it with the next sequence.
3. Copy the new files into the controller's `builds/`, replace `approved` by a rename, set the new version in the registry and restart the controller.
4. Start the update from Home Assistant.

The Echo restarts into the new slot as a trial. The controller confirms it only after the supervisor found the services healthy and the Echo proved over the network that it runs the approved pair. Otherwise the Echo restarts into the old slot by itself at the latest after 900 s, and the build stays blocked until `opendot_ota.allow_retry`.

## The lab

`bootctl-ubi/lab/cannoli/` runs the binaries of the real target in QEMU with a synthetic NAND of the same geometry and a kernel with the write guard. The board is QEMU's own, with the Cannoli names and the `/chosen` values of U-Boot added to its device tree. [Its description](ota-device-lab.md) lists the cases and the results.

## Limits

- **No slot write on a unit without USB** until [checks 0 to 7](buildroot.md#writes-to-nand) and [H1 to H8](uboot-wifi-ota.md) have passed on a unit with the same BL2 and working USB recovery (panel decision H4b).
- **Not tested on hardware.** The time to write and read back a slot, the behaviour of the MT8519 watchdog, the restart into a trial from this service and the memory use on the Echo are unknown.
- **The list is lost at a restart.** The approval list lives in `/run`. The controller sends it before every install, rollback and trial. The Echo therefore has no memory of the highest sequence across restarts, and whoever has the controller's SSH key could offer an older list that the approver signed. Such a list must still hold the running build. A stored list that no longer verifies counts as none, so its sequence is forgotten in the same way.
- **Enrolment files.** The running system of a default image cannot change `userdata`. Rotating a key there needs USB, or TECHO5 on a unit that still has it; an image with [`OPENDOT_WRITABLE_DATA=1`](ota-keys.md#writing-userdata) can do it itself.
- **A restart that hangs in the kernel.** The restart helper stops the services, asks the kernel to restart and asks again if the call returns; the control service starts another helper if the unit still runs after 90 s. Neither helps when the kernel itself hangs after it has stopped the watchdog. That gap and its candidate patch are in [watchdog-restart.md](watchdog-restart.md). Until the patch is in the image, such a hang needs a power cut, after which U-Boot starts the committed slot.
- **The control service is not restarted** when it dies. A trial then ends unconfirmed and the old slot returns. On a committed slot the unit keeps working but refuses updates until it restarts.
- **Fallback states.** After `both-failing`, `fallback-load-failed` or `manual` the installer refuses, as [bootctl.md](bootctl.md) requires. There is no remote recovery command.
- **Trust in the running system.** The seed and the services are readable by root on the Echo. A compromised running system can forge its own statements. It cannot approve a build.
