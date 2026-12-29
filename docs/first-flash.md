# The first flash of v1.0

One page for the day of the session. Details and commands: [new unit](new-unit-session.md), [session procedures](usb-session-procedures.md), [signing ceremony](signing-ceremony.md), [flasher kit](usb-flasher-kit.md). Where the pages differ, the page for the new unit is right.

**Status: no-go, and no date.** The documented USB path starts with `uboot-phase4b-ram-bl2.img`. The file is lost: nobody has found it, and Jakub confirmed on 25 December 2026 that no backup exists ([record](usb-session-procedures.md#the-ram-u-boot-image-is-missing)). Without it neither the RAM flasher nor the way back can start, so nothing on this page can begin. The rest is prepared for the case that a reviewed way is found later. That way would need its own review, and this page would have to be reviewed again with it. See the [list](#go-or-no-go) at the end. No unit has run this release or been written with this kit.

## At hand

- One Echo on the bench, wired for USB and with a switch for its power. No other Echo near it that could be mistaken for it.
- The Mac with the RAM U-Boot image (**does not exist any more**), the flasher kit, the approved package, the packed loader pair, the two records and the folders `access` and `stage` of the unit, each with its SHA-256 on paper or on a second screen.
- An encrypted second disk for the dump and the saved volumes.
- The Echo lock text, and the thread with the approvals of the last table.
- Time without a deadline. Between step 5 and step 7 the unit must not be left half written.

## Order

1. Compare the SHA-256 of every file with the notes. Start the RAM flasher twice from cold.
2. Dump the NAND, run `identify` and note the fingerprint.
3. `attach`, `status`, save the volumes, compare them with the dump, copy everything to the second disk and check it there.
4. Send the files of the unit: `access`, then `provision`. No speaker in `satellite.args`.
5. Practise the way back on slot B, then remove the power.
6. Write slot B, record 1, slot A, record 2. Read both back. Dry run of the loader from RAM.
7. Write the pair of loaders. Remove the power for 10 s.
8. Start slot B from cold three times, then try slot A once and see the unit return to slot B.
9. Leave USB connected. The checks 0 to 7, the updates over Wi-Fi and sealing are other sessions.

## Stop rules

Stop, write nothing more and keep the output, if:

- a SHA-256, a `VERIFIED` line or the comparison of a dump is missing or different;
- `identify` reports any failure, above all another `anti-rollback-version`, BL2, TEE, SCP or MCUPM, or a `misc` whose first loader is not marked successful, or names `b` as the first loader;
- the unit has started from its NAND without a step that asks for it. Then the [rule for that](new-unit-session.md#an-unplanned-start-from-the-nand) comes first: a dump before `attach`, and `identify` again;
- the dry run does not give slot B and `fit=ok`. Then the loaders are not written;
- the first start is not slot B with the reason `normal`, `try-a` does not start slot A, or the unit does not come back in slot B. A unit with one working slot does not count as one with two;
- the RAM flasher does not start twice in a row from cold, or a step needs a second attempt for a reason that nobody can name;
- `cache` already has an OpenDot record, `userdata` does not mount, or `upd_marker` or `corrupted` is not 0;
- the second copy of the backup has not been checked;
- the host key at the first login is not the one made in advance;
- someone proposes a command that is not in these pages.

Before step 6 a stop costs nothing: the unit has only two new folders in `userdata`, and slot B is as saved. The exception is the practice in step 5: if it is interrupted, first finish the restore of `system_b` and `boot_b`. From step 6 on do not leave the unit there: finish the step, or go the way back.

## The largest open risk

It is not known whether BL2 starts the new pair of loaders. BL2 reads the pair from the NAND for the first time in step 8, and until then nothing can show whether it accepts it. This is question Q2b in [mainline U-Boot](mainline-uboot.md#8-open-questions).

- **Known:** on 18 December 2026 BL2 of the USB test unit started a container with OpenDot's U-Boot from `uboot_a`, from cold. The older pack script had copied its structure from Amazon's container, with any signature node in it.
- **Not known:** whether BL2 accepts the containers of today. `opendot-uboot pack` builds them from its own plain template, with hashes and without a signature. The template names `linux` as `os`, like Amazon's container. No Echo has started one. It is also not known which signature BL2 checks, or whether a unit from the factory that was never unlocked is stricter than the test unit.
- **If BL2 refuses the pair:** both loaders are OpenDot's, so nothing starts from the NAND, on any slot. There is no fallback. Only the RAM flasher over USB can repair the unit. Its window did not depend on `uboot_*` in any start seen so far.
- **What to do then:** no more than two cold starts. Then start the flasher, take a dump before `attach`, and go the way back. Do not try other containers in this session.
- **What it would mean for v1.0:** the tools accept only a stamped pair of one fixed structure (`check_uboot.py`, `opendot-uboot` and `opendot-flash write-pair`). If BL2 needs another structure, they cannot make such a pair. v1.0 can then not be installed until a separate change has been made, tested and reviewed, and both images have been built again.

## Way back

`opendot-flash rollback factory` with the saved volumes, then `opendot-flash access undo` ([commands](new-unit-session.md#way-back-to-the-factory-state)). It needs the RAM flasher, so USB, until both slots have started. It has been shown on a synthetic NAND only, never on an Echo. Afterwards the second slot, the trial and the boot counters are the first way back.

## Files that stay private

Never in a repository, a message, an issue or a chat: the dump and the saved volumes, the fingerprint, serial numbers and MAC addresses, `access/` with the Wi-Fi key, the login key, the host key, the state folder of the controller, the backup of `userdata`, the approver key, the FIT key and their passphrases. Private keys of the FIT and of the approver do not come to the Mac at all.

## Decisions for Jakub

| Decision | Options | Recommendation |
|---|---|---|
| Source of v1.0 | `next`, or the frozen `799b3ab6` | `next`: it has the later fixes of the transfer tool, the checks of the dump and the commands for a new unit. With `799b3ab6` the tools of the session still come from `next`, and image, package, approval and matrix are repeated |
| FIT key of the first flash | a development key; the release key at once. The loader checks it in both cases, because the tools pack no loader without a key ([details](signing-ceremony.md#the-choices)) | the development key: test builds must never carry the release key, because sealed units would start them for good. The price is a second USB session before sealing |
| Where to sign | an offline x86-64 computer from a live USB stick; a Linux VM on the Mac; the container | the offline computer. Real keys never go into the container |
| Which Echo | the new one; the unit of 23 December | the new one: its state is known, and its dump is a clean way back. The other one only after its own dump and `identify` |
| Fire OS in both slots | remove it, with the saved volumes as the way back; keep it in slot A | remove it: how OpenDot's loader treats a factory slot has not been tested, so a kept one is not a fallback that counts |
| Firmware of the new unit is not the known one (`identify` fails) | send the unit back or keep it closed; let the factory system update itself and dump again; review the difference | decide only with the output in hand. The former unit had the firmware of June 2026, so a unit from the shelf can well be older. An update can also bring a version that is too new |
| Speaker, writable data, U-Boot updates, kernel hardening | off; on | all off in v1.0 |
| Voice satellite in the first image | without it, as the release image is built; build the image again with it | without: the first flash then tests only start, network, update and way back. There is no wake word and no voice, and `satellite.args` has no effect until an update over Wi-Fi brings the satellite |
| Check 7 and sealing | in the same session; later | later, after gates A to E |

## Go or no-go

| Item | Owner | State |
|---|---|---|
| Release commit reviewed, matrix and two equal image builds | thread | done, [record](pre-sealing-readiness.md#one-commit-for-everything) |
| Signing rehearsed with throwaway keys, keys deleted | thread | done, see [the rehearsal](signing-ceremony.md#rehearsal) |
| Flasher kit built and verified in both parts | thread | done: FIT `59be5081…`, all 39 phases of the NAND lab, the FIT lab, the dump and the [save and rollback](usb-flasher-kit.md#what-was-tested) |
| Risk review of gates A and B without an open blocker | thread | done: three rounds by an independent reviewer, no blocker and no should-fix finding left. It covers the session from the running RAM flasher on, not the two blocked items below |
| RAM U-Boot image for the documented USB path | nobody | **blocked. The file is lost and has no backup. No owner until a reviewed way exists** |
| How the RAM flasher gets onto a locked factory unit | Jakub | **blocked, not worked on** |
| The decisions above | Jakub | open |
| USB wiring, two cold starts of the flasher (gates A1 and A2) | Jakub | open |
| Dump, `identify`, saved volumes, second copy (gates A3 and A4) | Jakub | open |
| Keys made, build signed and approved, loader pair packed | Jakub | open |
| Wi-Fi, login and host key files, first enrolment | Jakub | open |
| Approval in the thread of the session: this unit, Fire OS removed from both slots, the unit may be lost | Jakub | open |

**Go** only when every line is closed.
