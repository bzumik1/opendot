# Second audit before sealing, v1.0

Independent audit of commit `799b3ab6` on 24 December 2026. It follows the audit of `0465ed52` of 23 December, which found nine blockers. Line numbers are those of `799b3ab6`. The auditor read code, logs and files and ran offline tests. No Echo was contacted and no image was built.

## Verdict

| Question | Verdict | Why |
|---|---|---|
| Flash over USB with the case open | **Not yet** | The audited image and the flasher are sound. What is written to the unit does not exist yet: no signing decision, no signed builds A to D and F, no stamped loader pair, no approved package. No unit with working USB is named, the required risk review has not been done, and two steps of the session have no usable command. |
| Seal the case | **No** | None of the hardware checks 0 to 7, no OTA of this release and none of H1 to H8 has run on an Echo. Checks 4 and 6 and a part of check 5 cannot be carried out with the tools that exist. Check 7 lacks the evidence that it cannot destroy the unit. |

No new fault was found that would make the image, the installer, the guards or the loader pair unsafe.

## The nine blockers of the first audit

| # | Blocker | State | Evidence |
|---|---|---|---|
| 1 | No production FIT key, signed FITs or stamped pair | **Open** | [ota-keys.md](ota-keys.md) line 15: the key is "not decided", and "No production key exists." [Plan](non-usb-update-plan.md#before-soldering) lines 486 to 494 are unticked |
| 2 | No program on the computer to move the dump and the images | **Closed in software** | `tools/usb-flasher/transfer.py`. Its 34 tests passed again in this audit, and the QEMU logs are good. Never run on an Echo, its USB serial port or a Mac |
| 3 | `make-ota-package.sh` could not use a key with a passphrase | **Closed** | `fef1d74b`; `tools/make-ota-package.sh` lines 60 and 218 to 223. The log shows 4 packages and 35 refusals |
| 4 | The power cut in step 16 waited for `upd_marker`, which never changes | **Closed** | `967a9145`; `tools/ota-cut-signal.sh`, plan lines 572 to 580. Its 9 checks passed again. Never run on an Echo |
| 5 | Check 7 had no procedure and no tool | **Changed** | Both exist now ([kit](usb-flasher-kit.md#check-7-the-volume-table) lines 191 to 247, `opendot-flash table`) and pass on synthetic NAND. The evidence about BL2 and the risk review are open |
| 6 | Hardware checks, real OTAs and H1 to H8 never run | **Open** | [Gates A to E](ota-safety-audit.md#7-pre-sealing-gate-checklist): no box is ticked |
| 7 | Gate B1: the stage 1 matrix did not run on this image | **Closed** | `27b93513`; both summaries show 13 of 13 and no failed self-test |
| 8 | No document stated what is ready | **Closed** | `827c1dc0`, [pre-sealing-readiness.md](pre-sealing-readiness.md). Its wording is too positive in two places, see below |
| 9 | Wrong statement about raw blocks in `uboot-wifi-ota.md` | **Closed** | [uboot-wifi-ota.md](uboot-wifi-ota.md#hardware-checks-before-the-port-is-closed) line 328 now names the `bench` and `block` commands |

Five are closed in software, one closed as far as software can show, one has changed, and two are open.

## Review of `0465ed52..799b3ab6`

**Transfer tool (`d965a5a1`).** No blocker. Three limits:

- `get` tests the rule "not inside a Git tree" on `Path.absolute()` (line 684), while `dump` uses `resolve()` (line 854). A target folder that is a symbolic link into a repository passes; this was reproduced. A backup could then end up in a work tree. Low risk, one-line fix.
- `get` takes only regular files and folders. It cannot read a volume such as `/dev/ubi0_4` directly, which step 2 of the session needs.
- The run in QEMU used the older FIT `2d292979…`. The [kit document](usb-flasher-kit.md#transfer) says so; the readiness document does not. The full dump took 23 minutes there. The speed on an Echo is unknown.

**Web flasher (`ae9b0472`, `799b3ab6`).** The page and its Rust companion were both read. The two apply the same rules: a strict FIT tree, stamps that belong together, anti-rollback version exactly 2, both hashes typed by hand, files hashed and inspected again directly before each write. No fault found. The limits are documented: copy B is read back but never started, the tool cannot tell which copy BL2 prefers, and it does not check the public key inside a loader. It has run only against a simulated Echo.

**New flasher FIT.** It contains the intended kernel without the guard, the `opendot-flash` of this commit, and nothing unexpected. `web-flasher/shared/plan.json` pins the same three hashes. All 30 lab phases passed with exactly this FIT.

**Smaller commits.** `4a2e90b1` (no `timeout` in `od1.sh`), `1370a9c1` (`table` commands) and `b0001700` (ring state in the peripherals check): no fault found.

**CI.** `799b3ab6` is on no remote branch, so GitHub CI has never run on it. The integrator replayed the jobs locally. The failures there were missing tools in the container or were repeated later with success. Two jobs were not run, and the readiness document names them. Plan line 485 ("CI is green") is therefore open.

## Files

All hashes were computed again. `SHA256SUMS` matches, and nothing has changed since the first audit.

| File | Bytes | SHA-256 |
|---|---|---|
| `cannoli-612-Image` | 11382792 | `13b2fd8d0f371b049f1e4700c6cc43305acafa77db4b58b16a275c65f6ce573e` |
| `mt8519-amazon-cannoli-ro.dtb` | 24539 | `1737f7d832d74c4ae5b36549cf95d61a985962a1de8b81c4e3a7ce161d3ac117` |
| `mt8519-amazon-cannoli-ram.dtb` | 24514 | `839225848c06c6525a0b6f6b3c170fd2870a6469a363aba00057056d9aa16e5a` |
| `system-cannoli-base.sqfs` | 8060928 | `c2aea616598a08a98d3b5df2dd8f0c57a3a6920f1f4bca9c032a2fa167d9ea0c` |
| `system-cannoli-base.manifest` | 113 | `8d5a0ab843241020e604eba3a01b8974935280abec443163ed2b13d22b7537df` |
| `SHA256SUMS` | 461 | `0ae19cdde258c990b9b625f1a390c2e360dd5298d3848a4f20f6287c54beec1e` |
| `kit3/opendot-usb-flasher.itb` | 5813460 | `bba7f7defd094ada7a88b44ea0939b7e52bd7c779d6f807e55d7e834d8a22121` |

**"Nothing since `141cf5c3` goes into the image" is true.** Outside `docs/`, `tools/`, `web-flasher/` and `.github/`, the difference is `README.md`, one line in a test module of `agent/src/voice_input/satellite.rs`, the lab in `bootctl-ubi/lab/cannoli/`, a test fixture of `bootctl`, and one `# shellcheck` directive in `post-image.sh`.

Three things to know about these files:

- They are **not the files to flash.** They are unsigned, and `OPENDOT_UBOOT_UPDATES` and `OPENDOT_WRITABLE_DATA` are off. A signed FIT of this build can be build A only if both stay off.
- `out-wd` beside them is a test build with both options on. Never flash it. The older FIT `2d292979…` is superseded.
- They exist only on the build machine. The computer of the session needs a copy with verified hashes.

## The USB session, step by step

Read as Jakub would follow it: [the plan](non-usb-update-plan.md#before-soldering), then the kit, the checks 0 to 7 and the gates. "Blocks" says what cannot happen before the gap is closed.

### Before the session

| Where | Gap | Blocks |
|---|---|---|
| Gate A1 | The unit is not named. The records say that no unit has USB ([recovery-limits.md](recovery-limits.md)). The plan names the loader, FIT and `cache` sequence of the old bench unit | Flash |
| Plan 486 to 494 | Builds A to D and F, the stamped pair and the package do not exist. B, C and D need one small commit each, and F needs a build whose `S45opendot-ota` starts nothing. Nobody has prepared these commits | Flash |
| [fit-key-lifecycle.md](fit-key-lifecycle.md) line 37 | The approver key "is not proposed for release while its tool takes only an unencrypted file". `approve-package.sh` still takes only such a file | Flash, or an accepted exception |
| Plan 496 and 543 | Step 8 needs a RAM build of the new loader. No file and hash is recorded | Step 8 |
| Plan 505 | Written and reviewed procedures for checks 0 to 7 are required. Only check 7 has one | Seal |
| Plan 508 | `risk-reviewer` must clear the sequence. It is a Fable agent, and Fable was excluded for this work. This audit does not replace it | Flash |
| Two tools | The web flasher and `opendot-flash` each have their own order of steps, and no page says which one this session uses. The web flasher has none of the hardware checks | Flash |

**Recommendation:** use the plan with `opendot-flash` and `transfer.py`, and do not mix it with the web flasher in one session.

### During the session

| Step | Gap | Blocks |
|---|---|---|
| 1 | No command and no file name for the RAM boot. They are spread over [mainline-uboot.md](mainline-uboot.md). Gate A2 wants two cold starts of the RAM flasher, step 1 only one | Flash |
| 2 | "Save `boot_*`, `system_*`, `uboot_*` and `cache` as files" has no command. The way back needs these files. `bench save` covers only the loaders and `misc`, and `transfer.py get` cannot read a volume | Flash |
| 2 | The full dump can be made but not restored: no procedure exists (kit line 234). It is an archive, not a way back | Known limit |
| 2, 4, 6, 7 | The kit says to make all slot records before the session (line 251), but `OLD_A` and `OLD_B` may come only from step 2. Sequence 8, 9 and 10 assume that `cache` holds 7. Line 264 says how to adapt | Ambiguous |
| 9, 10 | `write-pair` replaces both writes and has no cold start in between. If the new loader does not start, only USB helps. Follow lines 549 to 551: start the RAM flasher from power off directly before | Known risk |
| 11 to 17 | Clear and complete on paper | |
| Gate B4 | "Each was started and committed once", but the plan commits slot A only through the OTA in step 12. Gate B can be finished only after step 12 | Ambiguous |

### Checks 0 to 7

| Check | Can it be done today? | Gap |
|---|---|---|
| 0, 1, 3 | Yes, with the plan | Practising a restore (gate B2) needs the saved volumes of step 2 |
| 2 | Yes | One sentence, no procedure |
| 4 | **No** | `UBI_IOCSPEB` is called only by the QEMU guest `tools/ubi-guard-qemu/guest.c`. There is no program for the Echo |
| 5 | Partly | `ota-cut-signal.sh` covers a cut during the slot write. For a cut during a `cache` write and during a forced move there is neither a signal nor a program. A `cache` write is short, so hitting it by hand is luck. Gate C6 has the same problem |
| 6 | **No** | The block-by-block comparison of raw dumps through the VID headers has no tool. Gate C1 and the alternative to check 7 need the same tool. Parsers to build on exist in `tools/uboot-presealing.py` and `tools/opendot-flasher/src/core/ubi.rs`. It needs at least four more full dumps |
| 7 | **Not safely** | See below |

### Check 7 and its evidence

The commands exist, and the procedure is precise about its stop conditions. It makes a state in which BL2 may stop. The only way back is the USB window of BL2, so it matters whether BL2 opens that window **before** it reads the volume table.

- **What the records show:** the window opened on every start seen, also with other faults in the NAND boot. The table was whole each time. That does not answer the question.
- **What would show it:** a serial log of BL2, or the order of the calls in its code. The Echo Dot 5 has no UART wired, and neither had the USB test unit ([mainline-uboot.md](mainline-uboot.md) lines 371 and 904). So the serial log that the procedure suggests needs wiring that is not there. Without it, step 5 of a round ("watch the serial console") cannot show BL2 itself, only whether something starts after it.
- **What software can still do:** read the order in the disassembly of BL2 from Jakub's own backup. The binary and longer listings stay out of the repository. If the result is clear, it is the evidence; if not, only UART or acceptance of the loss remains.
- **The alternative** in plan line 591 is to prove that installer and guard never write the table. It is written only for the case that check 7 *fails*. Gate C2 and step 18 do not mention it. If Jakub would rather not risk the unit, the plan must say that this proof also replaces a check 7 that was *not done*. It needs the comparison tool of check 6 and a clearance by `risk-reviewer`.
- **What a pass does not show** (kit lines 240 to 245): only copies with the same content are tested, no half-written page and no half-finished erase.
- **Order:** check 6 comes before check 7. The kit also wants H1 to H8 first. If loader updates stay off, H1 to H8 are not needed, and the kit does not say what then applies.

**Recommendation:** disassemble BL2 first. If it does not settle the order, take the alternative instead of risking the unit, and change plan line 591 and gate C2 to say so.

### Two statements in the readiness document to correct

- Line 5 says "the software is ready for the bench session". Checks 4 and 6 and a part of check 5 of that session still lack their tools.
- Line 11 answers "may the image be flashed" with "Yes, after gate section A". It also needs the signing decision, the signed builds, the pair and the package, as lines 43 and 146 of the same page indicate.

## Checklist for Jakub

In order. Every part depends on the parts before it.

### 1. Decisions

- [ ] 1. Which unit is sealed, and that it gets USB wiring again. Its loader, FIT and `cache` state replace the old values in the plan. If its UART0 can be reached (1.8 V), wire it too: a BL2 log would settle check 7.
- [ ] 2. Signing: a loader that enforces a key, or a development loader without one. **An enforcing loader fixes the key for the life of a sealed unit:** no tested way to replace it exists. The packages need signed FITs in both cases. The decision includes who keeps the FIT, approver and controller keys, and in which two places.
- [ ] 3. The approver key: accept an unencrypted file for this release, or wait for the tool to be changed.
- [ ] 4. Loader updates over Wi-Fi: on, with H1 to H8 on the unit and a written acceptance of H-6, or off, with the loader fixed for good. Off is much less work and risk. H2 to H8 need builds with `OPENDOT_UBOOT_UPDATES=1`, which the audited image is not.
- [ ] 5. Writable `userdata`: off means that Wi-Fi and keys cannot change on the sealed unit. A later system update can switch it on ([audit](ota-safety-audit.md) line 222), but the hardware test of gate C6 needs USB, so do C6 now if it may ever be wanted.
- [ ] 6. Check 7: evidence, the alternative proof, or a written statement that the unit may be lost.
- [ ] 7. Who does the required risk review, and with which model.
- [ ] 8. Speaker playback on this unit. Until then `satellite.args` names no speaker.
- [ ] 9. Whether a connector or the test pads stay reachable after sealing. This audit recommends it: it is the only repair for every remaining risk.
- [ ] 10. Whether the integrated branch may be pushed, so that CI runs.

### 2. What software can still close, without an Echo

Needed before the flash:

- [ ] 11. CI green on the integrated commit (after 10).
- [ ] 12. A command that saves the volumes of step 2 as files, for example `opendot-flash save` with `transfer.py get`.
- [ ] 13. Step 1 with exact commands, file names and hashes for the RAM boot, and the RAM build for step 8.
- [ ] 14. The four small commits for builds B, C, D and F.
- [ ] 15. The plan rewritten for the chosen unit, with one tool for the session and the ambiguities above removed.
- [ ] 16. After decisions 2 to 5: keys (made by Jakub), signed builds, stamped pair, approved package, and the controller in Home Assistant with this unit enrolled. Check the pair with `tools/usb-flasher/check_uboot.py --pair`, and copy all files to the computer of the session.
- [ ] 17. The risk review of the whole sequence.

Needed before sealing, best done before the session:

- [ ] 18. A small program for the Echo that forces a block move (check 4).
- [ ] 19. A signal or program for cuts during a `cache` write and during a forced move (check 5, gate C6).
- [ ] 20. A tool that compares two raw dumps block by block (check 6, gate C1, alternative to check 7).
- [ ] 21. Reviewed procedures for checks 0 to 6.
- [ ] 22. The disassembly of BL2 for check 7.
- [ ] 23. Small fixes: `resolve()` in `transfer.py get`, and the two statements in the readiness document.

### 3. What needs USB, with the case open

- [ ] 24. `transfer.py check` on the computer of the session. Two cold starts of the RAM flasher (gate A2).
- [ ] 25. Raw dump **before** UBI is attached, then the saved volumes, a second reading, and a copy on a second disk (A3 to A7).
- [ ] 26. Per-device files, then slot B, `cache`, slot A (steps 3 to 7). Practise one restore (B2).
- [ ] 27. The loader pair, last (steps 8 to 10, gates D1 and D2).
- [ ] 28. OTA over Wi-Fi with USB still connected: steps 11 to 17, and gates C3 to C6.
- [ ] 29. Checks 0 to 6, with the raw dumps compared.
- [ ] 30. H1 to H8, only if loader updates will be on.
- [ ] 31. Check 7 or its alternative, last of the risky checks.
- [ ] 32. Gate E: 50 starts, several days of operation, one more OTA, the backup read back, and the written decision to seal.

**Seal only when every box is ticked.** If one check fails, leave the port accessible.

## What this audit did not check

- Nothing ran on an Echo. All statements about BL2 come from the project's records.
- No image was built again. The equality of image and source rests on the difference between the commits, the recorded hashes and the integrator's build logs.
- The QEMU matrices were not run again. Their logs and summaries were read.
- The tests run again were `test_transfer.py` (34), `test_opendot_flash.py` (6), `test_check_uboot.py` (5) and `test-ota-cut-signal.sh` (9 checks). All passed.
- The web flasher's browser tests were not run again. The pair with the companion was tested by the integrator in one browser only.
