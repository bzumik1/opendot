# Pre-sealing flash readiness status

State of 23 December 2026 for the branch `t3-hp/integrated-v1-complete`, frozen at `799b3ab6`. It answers the [OTA and NAND safety audit](ota-safety-audit.md): what is ready, what was only shown in QEMU, and what still needs a unit with USB. The present branch is ahead of it and gives another image: [what changed](#the-branch-after-v10). On 26 December 2026 the whole matrix ran on [one commit](#one-commit-for-everything) of that branch, `bdc99fb0`.

**The image has passed the labs, but the bench session cannot start yet.** Still missing: the [signing decision, signed builds, the stamped pair and the approved package](#decisions-and-preparations-left-to-jakub), the wiring, [the RAM U-Boot image for BL2](usb-session-procedures.md#the-ram-u-boot-image-is-missing), which nobody has found, and the risk review of the session. **The port must not be sealed yet, and no unit without USB may get a slot write.** Nothing on this page was tried on an Echo. No unit has USB today ([recovery limits](recovery-limits.md)), so every hardware item below is open.

| Question | Answer |
|---|---|
| Can the merged tree be built into a release image? | Yes, see [the image](#the-image) |
| Do all labs of the audit pass on it? | Yes, in QEMU on synthetic NAND, with one limit: no run writes a complete real loader next to a system update. For v1.0 at `799b3ab6` the runs are spread over [several commits](#test-matrix). For the branch after it they are all from [one commit](#one-commit-for-everything) |
| May the image be flashed over USB on a unit with a verified way back? | Not these files: they are not signed. The signed builds of the same commit may, after gate section A, with the stamped pair and the approved package, and with [Jakub's approval and the review](../CLAUDE.md#the-echos) |
| May the image go to a unit without USB? | No. The hardware checks 0 to 7 come first |
| May the port be sealed? | No. Sections A to E of the [gate checklist](ota-safety-audit.md#7-pre-sealing-gate-checklist) are open |
| May U-Boot updates be switched on? | No. H1 to H8 come first, and H-6 stays a risk that Jakub has to accept in writing |

## The image

This is the image of v1.0. Built from a clean clone of commit `141cf5c3` with `OPENDOT_OTA=1` and every other option at its default. A second clean build from commit `8bab129e` in another directory gave the same `SHA256SUMS`, and so did two more on 24 December 2026 from `635bbed3`, with 6 and with 5 jobs. No later commit up to `799b3ab6` changes a file that goes into the image, see [the proof](#why-the-image-of-141cf5c3-still-stands). The files are in `/workspace/od-integ2/out-rel/build/images` on the build machine and are not in git.

| File | Bytes | SHA-256 |
|---|---|---|
| `cannoli-612-Image` | 11,382,792 | `13b2fd8d0f371b049f1e4700c6cc43305acafa77db4b58b16a275c65f6ce573e` |
| `mt8519-amazon-cannoli-ro.dtb` | 24,539 | `1737f7d832d74c4ae5b36549cf95d61a985962a1de8b81c4e3a7ce161d3ac117` |
| `mt8519-amazon-cannoli-ram.dtb` | 24,514 | `839225848c06c6525a0b6f6b3c170fd2870a6469a363aba00057056d9aa16e5a` |
| `system-cannoli-base.sqfs` | 8,060,928 | `c2aea616598a08a98d3b5df2dd8f0c57a3a6920f1f4bca9c032a2fa167d9ea0c` |
| `system-cannoli-base.manifest` | 113 | `8d5a0ab843241020e604eba3a01b8974935280abec443163ed2b13d22b7537df` |
| `SHA256SUMS` | 461 | `0ae19cdde258c990b9b625f1a390c2e360dd5298d3848a4f20f6287c54beec1e` |

`Image` and device tree together leave 1,290,269 bytes of the FIT limit of 12,697,600 bytes.

| Setting | Value in this image |
|---|---|
| Slot writer (`opendot-ubi-install --writer`) | `leb-change`. The image build fails with any other |
| `CONFIG_MTD_UBI_OPENDOT_GUARD` | `y` |
| `CONFIG_MTD_UBI_OPENDOT_GUARD_USERDATA` (`OPENDOT_WRITABLE_DATA`) | off |
| `CONFIG_MTD_UBI_OPENDOT_GUARD_UBOOT` (`OPENDOT_UBOOT_UPDATES`) | off |
| `CONFIG_WATCHDOG_NOWAYOUT`, `CONFIG_WATCHDOG_HANDLE_BOOT_ENABLED` | `y` |
| `opendot,playback-enabled` | in the installed device tree, deleted from the one for RAM starts |
| `OPENDOT_SATELLITE`, Improv over Bluetooth, boot observer, the microphone daemon | off |

`tools/make-source-bundle.sh` writes the sources and notices that go with these files.

These files are not signed. Every key used in the labs was thrown away: the signed FITs, packages and the U-Boot pair of the tests must never go to a unit. The release is signed later with the real keys, with the tools of `799b3ab6` or later, because `tools/ota-keys.sh` and `tools/make-ota-package.sh` were fixed after `141cf5c3`.

### Why the image of `141cf5c3` still stands

`git diff --stat 141cf5c3..799b3ab6` was read file by file. This holds for v1.0 only: two files of `bootctl` changed after it, see [below](#the-branch-after-v10).

| Changed after the image was built | Why the image stays the same |
|---|---|
| `buildroot/board/cannoli/post-image.sh` | One line, the directive `# shellcheck disable=SC3013` |
| `agent/src/voice_input/satellite.rs` | One line inside the test module |
| `bootctl-ubi/lab/`, `bootctl/tests/data/handover.txt` | Lab and test fixture |
| `tools/`: labs, tests, flashers, packages, keys, the source bundle, `opendot-ctl`, `player-loop`, `ota-cut-signal.sh` | Programs for the computer or the lab, not installed by the image build |
| `web-flasher/`, `docs/`, `.github/`, `README.md` | Not part of the image |

Kernel patches, device trees, the kernel and Buildroot configuration, `post-build.sh`, the init scripts, the lock files and the code of every installed program are the same. The second build from `8bab129e` covers most of these commits. The two builds from `635bbed3` cover all of them.

## The branch after v1.0

`t3-hp/integrated-v1-next` starts at `799b3ab6` and gives another image. The change comes from the fuzzing of the parsers: `bootctl/src/fdt.rs` and `bootctl/src/uboot_bundle.rs` refuse more damaged inputs. `agent/src/output.rs` and `ota/src/service/loaders_tests.rs` changed only in tests and `tools/build-image.sh` only in the checks before a build, so neither changes the image. This image was built from a clean clone of `24291637` with `OPENDOT_OTA=1` and every other option at its default. It is not signed either, and it does not replace the image of v1.0 unless Jakub decides that.

| File | Bytes | SHA-256 | Against v1.0 |
|---|---|---|---|
| `cannoli-612-Image` | 11,382,792 | `97ef5a95510ec0da6efd3317c4a5a289d3403db8e40b271a3d32a2a1dc4ab7e3` | differs |
| `mt8519-amazon-cannoli-ro.dtb` | 24,539 | `1737f7d832d74c4ae5b36549cf95d61a985962a1de8b81c4e3a7ce161d3ac117` | same |
| `mt8519-amazon-cannoli-ram.dtb` | 24,514 | `839225848c06c6525a0b6f6b3c170fd2870a6469a363aba00057056d9aa16e5a` | same |
| `system-cannoli-base.sqfs` | 8,073,216 | `ab2b8876cf80308531831216f37c9a530db1889eb620a5854a79e577075b4955` | differs |
| `system-cannoli-base.manifest` | 113 | `9ed0c086c7e4a31bef32fba2ae45c689d69d17d576c3ac78ebc316ef52c51011` | differs |
| `SHA256SUMS` | 461 | `c2a93e79789fd1cffbe24d7421e6de10f4737682d94c17636e1602582bfce394` | differs |

Both images were unpacked and compared. In the system only `opendot-ota-control`, `opendot-ubi-install` and `opendot-ota-restart` differ. In stage 1 only `system.manifest` differs, which carries the hash of the system, and that is why the kernel file differs. The kernel configuration is the same. The settings are those of the table above, and the image check passes.

Every lab below, except `check_fit.py` and the fuzz suite, ran in QEMU. All are newer than the merge of the parser fixes. None boots the built system: the OTA and loader labs compile their guest programs from the named commit, and nothing in the merges touched the lab kernels. The commits after `24291637` change only the flasher tool, tests, a lab script and documents.

| Lab | Result | Commit |
|---|---|---|
| [Cannoli lab](ota-device-lab.md), loader updates off and on | 9 of 9 and 10 of 10. `s10`: 12 pairs of transfers at the same moment, exactly one writer each | `424c4d3e` |
| Cannoli lab with writable data | 10 of 10 | `24291637` |
| Loader update lab, without and with writable data | 35 of 35 cases each, 61,919 checks each, as for v1.0 | `24291637` |
| NAND lab of the flasher | all 30 phases, FIT `bba7f7de…`, the same file as for v1.0 | `49c998db` |
| FIT lab and `check_fit.py` | pass, all 15 cases, 11 of which need a built kit | `49c998db` |
| Dump, save and rollback over the simulated serial port | [pass](usb-flasher-kit.md#what-was-tested) | `424c4d3e` |
| Mutation and fuzz suite, also with AddressSanitizer and libFuzzer | pass | `24291637` |

Scenario `s7` with loader updates first failed at `24291637`: the first transfer had ended before the second installer asked for the volume, so nothing was busy any more. That was a race in the lab and not a gap in the lock. The lab now holds the first transfer open, and an instrumented version of `s7` passed 5 of 5 runs. The committed `s7` passed once in each variant at `424c4d3e`.

Other suites on this branch:

| Suite | Result | Commit |
|---|---|---|
| `transfer.py` | 73 tests, also on Python 3.9.25 | `2a3450b2` |
| Mutation tests of the flasher | 18 tests, only in the tools image, because they need `fdtget` | `7a612f7e` |
| Web flasher | 281 unit tests (1 skipped), 209 device tests (2 skipped), 18 page tests | `24291637` |
| Companion | 267 tests (1 ignored), 7 browser tests (2 skipped) | `45e8d869`. `core_cable.rs` changed later, and only the test named below was repeated |

One test of the companion failed at `24291637` and also fails at `799b3ab6`, in 7 of 8 runs there: a flipped bit can hit the write command itself. The Echo then refuses the line and writes nothing, and the step has to be repeated. The test now does that, only when the Echo did not start the command, and passed 10 of 10 runs at `424c4d3e`.

A signed build must name one commit whose own labs have passed. The list above spans several commits and is not that proof. The next section is.

### One commit for everything

On 25 and 26 December 2026 every row of the [matrix](#test-matrix) and the steps of the GitHub workflows ran on one commit, `bdc99fb0`, each row in its own clean clone. The commit gives the image of the table above: two builds from clean clones, each into an empty `out`, have the same `SHA256SUMS`. Later commits change no file of the image and no tool of the session: `a0eed2dc` renews the handover fixture, and `d6ef7ba9`, `a0127532` and `de7ced09` correct three checks of the agent.

| Row | Result on `bdc99fb0` |
|---|---|
| T1 | Workspace: 1,493 tests pass, 26 ignored. `bootctl-ubi`: 331 pass, 6 ignored. The crates outside the workspace, `fmt`, `clippy` with and without all features, `check-repo.py`, the fuzz suite and the Home Assistant quality check pass, and so do the steps of the GitHub workflows, with the repeats named below. `aloop`: all 35 cases. Mute driver: 114 checks per boot, and all 14 modified drivers are caught |
| T2 | Guard lab, U-Boot option off: 81 of 81 cases, 26,127 checks. On: 81 of 81, 26,083 checks. `userdata` lab: 106 of 106 cases, 33,976 checks, with both options 106 of 106, 34,020 checks |
| T3 | Stage 1 matrix 13 of 13 with writable data 0 and with 1. The guard text with the foreign word `tee1` was refused on both slots. Whole boots: 35 of 35 cases, 95 boots, 1,565 checks |
| T4 | Cannoli lab passes in all four variants of U-Boot updates and writable data |
| T5 | ebch lab with `leb-change`, writable data 0 and 1: 46 cuts into each slot, no boot failure, no fallback, no lost slot |
| T6 | `/data` lab: 106 of 106 cases, 33,932 checks. `s9` passes with U-Boot updates off and on |
| T7 | 35 of 35 cases, 61,919 checks, 1,553 boots, without and with writable data |
| T8 | Unit tests of `ota` (33 and 6) and the busy tests of `bootctl-ubi` pass. The U-Boot lab refuses a loader update while a system update waits for its commit. `s10` of the Cannoli lab passes |
| T9 | NAND lab of the flasher: all 39 phases, FIT `59be5081…`. FIT lab: all 15 cases |
| T10 | Release image and the images with loader updates, with writable data and with both build, and each passes its image check |
| T11 | Handover check: 11 boots, 12 of 12 tests, with the fixture made from the files of the clean build. This closes L-5 of the audit |
| T12 | Torn volume table and repair at attach: cases `D.table.*` pass, 480 checks |

| Other suite | Result on `bdc99fb0` |
|---|---|
| Home Assistant Core 2026.12.2 | 6,640 agent checks, 447 of the update entity, 79 of the loader entity |
| Network lab of the updates | passes: 75 of 75 trial slots agree, 843 checks of installs and rollbacks, 80 of the interrupted commits |
| Watchdog restart lab | passes |
| Web flasher | 281 unit tests (1 skipped), 18 page tests, 209 device tests (2 skipped) with the real kit. The workflow has no kit and runs 150 of them |
| Companion | 267 tests (1 ignored), 7 browser tests (2 skipped) |
| Flasher tools | 75 tests of `transfer.py`, 18 mutation tests |
| Update package | `test-make-ota-package.sh` and `test-approve-package.sh` passed. One of the two pairs of kernel and system was from before the slot write guard. The package scripts now refuse it, so the run cannot be repeated with the same pairs. A [later run](ota-home-assistant.md#package-tests-of-1-january-2027) used two pairs with the guard |

Four limits remain. The labs run in QEMU on synthetic NAND, and no run writes a complete real loader next to a system update. The kernel of the flasher comes from `6d320f7` on purpose (M-12). The NAND lab was stopped by a time limit after 36 phases and continued with the same files. The image builds of `image.yml` with lab options that v1.0 does not have (the observer, Improv, the UL9 ring) did not run.

Repeated steps:

- The first run of T7 lost virtual machines because the machine ran out of memory. The repeat with three at a time passed.
- `simulated-ul9:age50`, a manual check of a simulated microphone with the host's clock, failed twice because it expected `unsynced` only. The input had closed earlier than expected, [as described](voice-input.md). After the correction three of three runs passed with 457 checks each, and so did one run of `simulated-ul9` and one of `simulated-ul9:age50:stepped`.
- The peripherals check failed twice, each time through a race in the check. A file of the agent closed while the check listed the open files (`d6ef7ba9`). And a status line said that the run was over and the ring still lit, because the run ended between the two halves of that line; the ring was released in the next pass (`a0127532`). After both corrections three of three runs passed, with the agent built from the same source.
- Steps that failed because the runner of this matrix had a program too few or too many, or lacked a path of the cross compiler, a compiler flag, the default handling of signals or the loopback interface of a network namespace were repeated after the runner was corrected. The tested files did not change.

The image has no voice satellite: that build option is off by default. A device test of the web flasher (`pair.test.ts`) failed once in many runs. It does not check that its simulated cut hit the write; when the cable drops before the write, the result it saw is right.

## The mandatory checklist of the audit

| Item | State |
|---|---|
| 1. Only the LEB writer, checked by the image build | done |
| 2. The guard refuses the layout volume and every volume update | done, guard lab |
| 3. Guard text with and without ` userdata`, compared exactly | done |
| 4. `S45opendot-ota` finds its keys in a mounted `/data` | done, run in the Cannoli lab with writable data |
| 5. `S42opendot-data stop` before the first write | done, case `s9` of the [Cannoli lab](ota-device-lab.md) |
| 6. Flasher with a stamped pair, E3-11, E3-13, E3-14 | done, all 39 phases of the flasher's NAND lab with a kit whose FIT has 5,816,380 bytes and the SHA-256 `59be50812f25fd544dba6285282bda1526e2f37f0161559d820068514caf09dc` |
| 7. Switch for `GUARD_UBOOT`, default off | done |
| 8. The panic guard covers loader jobs | done, unit test |
| 9. H1: playback not in the RAM device tree | done, checked on the built files |
| 10. Labs, results and handover fixture | done in QEMU, on [one commit](#one-commit-for-everything) for the branch after v1.0. For v1.0 the runs come from [several commits](#test-matrix). The results are in [uboot-wifi-ota.md](uboot-wifi-ota.md) and the handover fixture is renewed |
| 11. Documents follow H4b | done |
| 12. H2a, H2b, H3 and H4a unchanged | checked after the merges, see [below](#decisions-checked-again) |

## Test matrix

The audit asked for every row on one merged commit. The labs ran while the last test and tool fixes were made, so the column "Commit" names the tree of each run. Up to `799b3ab6` nothing changed that goes into the image (see [the proof](#why-the-image-of-141cf5c3-still-stands)).

| Row | Result | Commit | Open or different |
|---|---|---|---|
| T1 | Workspace and the crates outside it: 1,489 tests pass, 26 ignored. `fmt`, `clippy` with and without all features, `check-repo.py`, the fuzz suite and the Home Assistant quality check pass | `8bab129e` | Later fixes were tested one by one. The steps of the GitHub workflows were run again in a container, and those that need Docker on their own. This found one race in the ring test of `tools/ha-peripherals-check.py`, now fixed. Run later on `799b3ab6`: the `mute-driver` simulation of `micprobe` passes with 114 checks. The `aloop` job passes with two corrected tests (the Improv probe and the voice handoff), its 35 cases only on a quiet host: [3 of 3 runs, against 0 of 9 on a busy one](voice-input.md#runs-for-v10-on-a-busy-and-a-quiet-host) |
| T2 | Guard lab, U-Boot option off: 81 of 81 cases, 26,112 checks. On: 81 of 81, 26,228 checks. `userdata` lab: 106 of 106 cases, 33,889 checks, with both options 106 of 106, 33,853 checks | `a2204c33` | – |
| T3 | Stage 1 matrix with writable data 0: 13 of 13 on the second run. With writable data 1: 13 of 13. A guard text with the foreign word `tee1` was refused on slot a and on slot b, and the unit reset. With writable data the real stage 1 passed 35 of 35 whole-boot cases, 95 boots, 1,565 checks | `27b93513`, whole boots `a2204c33` | The first run with writable data 0 had 12 of 13: one QEMU guest hung in the reset of case `t7-flashC-bitflip-system_a`. 300 watched starts gave 6 such hangs, traced to a lost wakeup in QEMU 8.2.2 and not to the guest |
| T4 | Cannoli lab: 9 of 9 with U-Boot updates off and on. With writable data 10 of 10 with U-Boot updates off and on | `a2204c33`, `49199881` | Writable data first failed case `s9`: the key bundle lacked the mode of `opendot/`. Fixed in `49199881` |
| T5 | ebch lab with `leb-change`, writable data 0 and 1: update of A and B, 46 cuts into slot A and 46 into slot B. No boot failure, no fallback, no lost slot (0/0/0) | `a2204c33`, `49199881` | – |
| T6 | `/data` lab (T2, T3), and `s9`: a system update while a program saves, with U-Boot updates off and on | `49199881` | – |
| T7 | All 35 cases of the U-Boot lab: 61,919 checks without writable data and 61,919 with it, no failure | `a2204c33` | – |
| T8 | Busy refusal and the panic of a loader worker: unit tests of `ota` and `bootctl-ubi`. Loader update while a system update waits for its commit: two cases of the U-Boot lab. Both updates at the same moment: a unit test of the controller with 200 rounds, and `s10` of the [Cannoli lab](ota-device-lab.md) with 14 pairs, exactly one writer each. A stricter version of `s10` also proves that the controller was refused as busy and waited | `8bab129e`, `a2204c33`, both at once `799b3ab6`, stricter `s10` `4c7b3173` | `s10` opens both transfers but completes only the system update. A complete write of a real loader is not possible in QEMU |
| T9 | NAND lab of the flasher: all 30 phases, with the loader pair and the `table` commands. FIT lab passes | flasher `d965a5a1`, kernel `6d320f7` | The kernel is from the older commit because it must have no guard (M-12) |
| T10 | Release image and image with both options build. `--writer` is `leb-change` in both, and the RAM device tree has no playback | `141cf5c3` | The two images with only one option on were built later from `799b3ab6`. The one with loader updates passes the image check. The check script of `799b3ab6` refuses every image with writable data; with the seventh argument that it has since then, the one with writable data passes too |
| T11 | Handover check against the renewed fixture: 11 boots, 12 of 12 tests | `1325189e` | – |
| T12 | Torn volume table and repair at attach: cases `D.table.*` of the guard lab | `a2204c33` | What BL2 does with a torn table is hardware check 7 |

Also run against an isolated Home Assistant Core 2026.12.2: 4,986 checks of the agent (speech, media, timers, both LED rings, lost connections, HTTPS, a failed output and the sensors), 447 of the update entity and 79 of the loader entity. All pass.

The web flasher and its companion pass their suites with the stamped pair and with the real `opendot-flash.sh` of `799b3ab6`: 192 unit tests, 209 device tests, 246 tests of the companion, 18 browser tests of the page and 7 of the companion in three browsers. A session that the page began opens in the companion, with one U-Boot file and with a pair. Both engines accept the pair that `make-uboot-pair.sh` built for the labs and refuse it with the halves exchanged. All of this runs against the simulated Echo.

The watchdog restart lab (`tools/watchdog-restart/`, not in the image) passes in QEMU as well.

The network lab of the updates passed on the tree of `27b93513`, from the signed list in Home Assistant to the slot on synthetic NAND. The main counts:

- 50 rounds over the network gave the same result as the simulation, 75 of 75 trial slots agree.
- 12 resets during an install, 16 during a commit and 28 during the weekly check. The guest started again each time: after an install reset from the untouched slot, after a commit reset from the old or the new one.
- 12 health trials with 5 recoveries. Unapproved, damaged, swapped and interrupted files were refused.
- Home Assistant installed 50 updates and made 25 rollbacks against the guest, 843 checks.

The resets are simulated, some of them in the middle of a page write. None is a power cut of a real chip.

### Decisions checked again

| Decision | What was checked |
|---|---|
| H2a | The verified mute evidence stays `Evidence::NONE` (`tools/micprobe/src/hardware/switch.rs`), so no build opens the real microphone |
| H2b | Evidence can only be given for `TLV320ADC5140` with `LP5036`; `ak5704` and every unknown pair is refused before a device is opened, with a test |
| H3 | No file of echo64's `dsp/` directory is in the tree or in its new history. The microphone code of echo64 runs only as a separate process and is off by default |
| H4a | `tools/watchdog-restart/` is not in the image |

## What needs USB

The image and the labs cannot answer these. Each step runs on a unit with a verified way back over USB, under the Echo lock and the review rules.

| What | Where | Needed for |
|---|---|---|
| Restore the wiring, start the RAM flasher through BL2 twice, take and verify a full backup | gate A1 to A7 | everything |
| Write the image to both slots, practise one restore, compare both copies of the record | gate B1 to B6 | everything |
| Hardware checks 0 to 7: the guard, forced block moves, power cuts, and what BL2 does with a torn volume table (check 7 can cost the unit: nobody has shown that BL2 opens its USB window before it reads the table) | [buildroot.md](buildroot.md#writes-to-nand), gate C | sealing, and any slot write on a unit without USB |
| Write one stamped pair, A to `uboot_a` and B to `uboot_b`, read both back, start cold with the id of A | gate D1, D2 | sealing, **also when U-Boot updates stay off** |
| H1 to H8 and the written acceptance of H-6 | [uboot-wifi-ota.md](uboot-wifi-ota.md#hardware-checks-before-the-port-is-closed), gate D3 to D11 | only U-Boot updates over Wi-Fi |
| 50 starts, several days of running, one more update, the backup read back | gate E | sealing |

The flasher now has the commands for the raw blocks of H4, H6 and H7 and for check 7, with [a procedure for each](usb-flasher-kit.md#check-7-the-volume-table). They have run only on synthetic NAND. The run on a unit needs its own `risk-reviewer` pass and Jakub's written approval.

The backup and the images have to get to and from the flasher over its serial port. [`tools/usb-flasher/transfer.py`](usb-flasher-kit.md#transfer) does this on the command line, takes the raw NAND dump and saves the volumes for the way back. Its 73 tests pass, also on Python 3.9.25, and it ran in QEMU against the flasher's own init and shell: a full dump of 566,525,952 bytes, and a save of the five volumes with a [complete rollback from the saved files](usb-flasher-kit.md#what-was-tested). Two things are open:

- It has never talked to an Echo, to its USB serial port or from a Mac. Run `transfer.py check` first, on the computer of the session.
- That an interrupted dump goes on where it stopped is shown by unit tests, not in QEMU.

The [web flasher and its companion](web-flasher.md) also move files, but only inside their own guided session, which writes the stamped pair but has none of the hardware checks. Both know the final FIT and flash tool. They have run only against the simulated Echo.

If H1 to H8 are not done, the unit is sealed with `GUARD_UBOOT` off, and its loader stays as it is for the life of the unit.

## Decisions and preparations left to Jakub

- Speaker playback on real hardware ([audio.md](audio.md#decision-for-jakub)). Before the first start of this image, `userdata/opendot/satellite.args` of the unit must name no speaker.
- The signing key of the release and the approved package ([before soldering](non-usb-update-plan.md#before-soldering)).
- Whether `OPENDOT_WRITABLE_DATA=1` goes into the release. T3 to T6 and a real update with writable data pass in the Cannoli lab, so the software condition of the audit is met. It stays off until gate C6 passed on hardware.
- The LED ring limit of 26 of 255 is calculated from the data sheet, not measured ([peripherals.md](peripherals.md)).

## What this status does not cover

- The labs use synthetic NAND and lab kernels with the same patches, not the release `Image`. Stage 1 and the handover check use the files of the image build.
- QEMU does not model BL2, wear, bit errors or the behaviour of the real chip at a power cut.
- Kernel and device tree changes for the room temperature and the accelerometer are in the tree but not in the image ([upstream.md](upstream.md)).
