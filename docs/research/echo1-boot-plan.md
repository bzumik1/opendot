# echo1 boot plan: an echo64-based OpenDot image next to TECHO5

> Historical (2026-12-18): this plan assumed USB on echo1, which echo1 does not have. Superseded by [echo1 install without USB](../echo1-no-usb.md); kept for its device facts and the risk-review findings.

Status: reviewed by `risk-reviewer` (Fable), three rounds (thread B, 2026-12-18). Open after round 3
(fixed in the text below but not re-reviewed): way back (c) needs its own recovery FIT, and the stage-2
step-4 gate rests on (b) or (c) being shown on echo1; under CLAUDE.md step 4 therefore goes to Jakub
with these findings before it runs. Nit: probed vs written `uboot_a` pinned by sha256. Read-only research; nothing on echo1 was changed.
No IP addresses, MAC addresses or serial numbers in this file. Sources: echo64 at `c5a3c40`
(github.com/b0bs0n/echo64), techo5-dot at `2b050a1`, firebreak checkout, the local install logs, kept outside the repository (echo1's are `firebreak-unlock.log` and
`techo5-install.log`, the two that provision "Echo Dot 5"), and read-only SSH looks at echo1 on
2026-12-18 (`/proc/cmdline`, `/proc/mtd`, `/sys/class/ubi`, `dd` reads of `uboot_a` and `misc`,
`/sys/bus/i2c/devices/*/name`).

**Conclusion in one line:** echo1 can carry OpenDot in slot A (in place of rooted Fire OS) while
TECHO5 stays in slot B; boot A/B updates in the echo64 sense (`boot_b`/`system_b`) would overwrite
TECHO5, so updates must stay inside slot A (rootfs A/B on `system_a`/`system_b`, the kernel in place);
everything starts with a RAM-only USB boot.

## 1. How echo64 boots on cannoli

- **NAND boot chain.** BL2 (in `brhgptlk_0..3`) loads U-Boot from `uboot_a` (or `uboot_b`). `uboot_a`
  is a "shadowed FIT" around Amazon's 8349 U-Boot payload with a button hook
  (`scripts/uboot-buttons.S`, from Bryce Boe's cannoli-os-builder), checked in
  `flasher/echo64.c:1006-1036`. U-Boot reads `boot_<slot>` into `0x41000000` and runs
  `bootm ${loadaddr}#${loadcfg}` (`flasher/echo64.c:814`). echo64's `boot_a` FIT (`configs/boot-a.its.in:3-17`)
  holds an arm64 `Image` at `0x40200000`, the DTB at `0x46000000` and a switch_root initramfs at
  `0x52000000`, with all 15 stock `#loadcfg` configuration names, max `0xD0B000` (13.04 MiB) =
  the `boot_a` volume size.
- **AArch64.** Amazon's kernel is 32-bit; the 8349 BL31 in `tee1`/`tee2` enters an AArch64 kernel at
  EL2 through its SiP boot call (`README.md:22`, "EL2 VHE via BL31 SiP AArch64 boot"). That is why
  `migrate` refuses unless `tee1`/`tee2` hold the 8349 BL31 (`flasher/echo64.c:4004-4007`).
- **Unlock.** echo64's FIT is unsigned; `uboot_a` gets an 8-byte patch at payload `0x14960`
  (`mov w0,#1; ret`, `flasher/echo64_boards.h:15,42`), plus a restored stock `bootdelay`/`mtk_boot`
  env and a recomputed payload hash (`flasher/echo64.c:1038-1074`).
- **Stage 1.** `scripts/stage1-init.sh:1-14`: starts a 30 s watchdog, attaches `ubi0`, mounts
  `system_<slot>` (SquashFS via ubiblock) + tmpfs overlay + `userdata` as `/data` (RW), picks the
  slot from `androidboot.slot_suffix` (`docs/DEV-WORKFLOW.md:119`), switch_roots to `echo64-init`,
  which stamps `/data/echo64/boot-ok-_<slot>` when healthy (`aports/echo64-base/echo64-init.c:1225-1242`).
- **UBI layout.** Unchanged stock layout; echo64 never resizes it (`docs/DEV-WORKFLOW.md:11-14`;
  `mtd0..6` read-only in DTS, `mtd7` ends before the BBT tail).
- **LEB-3 slot switch (`echo64-slot-ctl`).** The two slot-branch instructions and the payload hash of
  `uboot_a` all lie inside UBI LEB 3 (`0xBD000..0xFBFFF`, asserted in `flasher/echo64_boards.h:28-32`);
  `set-default a|b` rewrites only that LEB with one atomic `UBI_IOCEBCH` (`aports/echo64-base/echo64-ota.c:648-700,
  850-870`). Branch patterns: `SA` = default A, `SB` = default B, `ONLY` = TECHO5-only
  (`echo64_boards.h:43-45`). Vol+ at power-on always boots the other slot (`docs/INSTALL.md:130`).
  This switcher is marked "Verified on churro" only (`README.md:35`), not on cannoli.
- **No OpenDot-usable fallback.** The "trial-boot guard" only refuses a second flip while the current
  slot has no boot-ok stamp (`echo64-ota.c:1827-1850`). U-Boot does keep a tries count in `misc` for an
  unsuccessful slot and counts it down (what happens at 0 is unknown; techo5-dot
  `docs/install-cannoli.md:262-264`), but slot A is marked successful, so it is dormant, and echo64 does
  not use it. A slot that hangs is rebooted by the watchdog (`panic=5`) into the same default slot; the
  way back is Vol+ (a person) or USB.
- **Kernel command line.** echo64's kernel has `CONFIG_CMDLINE_FORCE=y` (`configs/mt8519-612-base.config:77-78`),
  so U-Boot's `ubi.mtd=`, `ubi.block=`, `root=` and `androidboot.*` are ignored by the kernel; UBI is built
  in (`:124`) but attaches only when userspace asks (`scripts/stage1-init.sh:46`).
- **BL2 USB RAM boot** (`ramboot`, `rescue`; `docs/INSTALL.md:73`, `docs/DEV-WORKFLOW.md:106-115`,
  `flasher/echo64.c:3396-3424`): the flasher builds a RAM U-Boot from the 8349 OTA slice
  (`uboot-ram.img`, `mtk_boot=fastboot usb 0`, `flasher/echo64.c:815,1071`), patches an EL3 handoff into
  it (`flasher/echo64.c:2273-2295`, `scripts/uboot-el3-handoff.S:2-13`: no BL31, stub SMC vectors,
  enter the kernel at NS-EL2), uploads it in BL2's 500 ms USB window (`0e8d:2000`), then `fastboot boot`s
  the FIT. No volume is written by the flasher; but the kernel then runs whatever the FIT's initramfs
  does (echo64's attaches and mounts UBI, `/data` RW). Console on `/dev/ttyGS0` (`0525:a4a7`).
  Note: RAM boot skips BL31, so it does not test the NAND path's SiP entry, PSCI or OP-TEE services.
- **`echo64 migrate root@<ip>`** (`docs/INSTALL.md:93-114`, `flasher/echo64.c:3960-4115`): over SSH
  from 32-bit TECHO5. Pre-flight: root, not aarch64, active slot `_b`, `ubi0` RW, slot A not mounted,
  slot A volumes not mid-update and big enough, `uboot_a` exactly 1032192 B and a recognised shadowed
  FIT, 8349 BL31 in tee1/tee2, a UBI writer (`ubiupdatevol` or `ubiblock update`, else `--ubiblock`),
  `/tmp` >= max(FIT, SquashFS) + 8 MiB and enough MemAvailable. It pulls `uboot_a` to the host,
  computes the canonical (unlock + **default slot A**) image, then writes **`boot_a`, `system_a`, and
  `uboot_a` last** (with target-side rollback on readback mismatch); `--dry-run` writes nothing,
  `--keep-uboot` skips the `uboot_a` write (`flasher/echo64.c:4069,4307`). Result: slot A = echo64
  (replacing Fire OS), Vol+ = TECHO5 in slot B **until the first `echo64-ota upgrade/add/del`, which
  writes `boot_b`/`system_b` and so destroys TECHO5** (`docs/INSTALL.md:114`).

## 2. What is on echo1 now

| Item | echo1 (read 2026-12-18) | Source |
|---|---|---|
| Firmware | Fire OS 8349; launch firmware upgraded to 8349 incl. `tee1/2` and `brhgptlk_0..3`; anti-rollback eFuse burnt (one-way, done) | `firebreak-unlock.log:142-176` |
| Slot A | rooted Fire OS 8349: `boot_a` stock, `uboot_a` firebreak's rooted U-Boot, `system_a` rooted system | `firebreak-unlock.log:149-152,220-228` |
| Slot B | TECHO5 v1.0.107: `boot_b` = TECHO5 image built from the unit's `boot_a` (Fire OS 5.4.86 armv7 kernel + TECHO5 ramdisk); rootfs in `/data` (`/store/techo5/slots/a`, `active=a`, `0 healthy`); `system_b` = unused stock Fire OS system; `uboot_b` = firebreak's slot-B ("recovery-b") U-Boot | `techo5-install.log:42-48`, SSH, `firebreak/cannoli_build.py:47` |
| TWRP | in no slot any more (overwritten by TECHO5 in `boot_b`); kept as `techo5-dot/backups/<serial>/twrp-boot_b.img` on the Mac | `techo5-install.log:20`, techo5-dot `docs/install-cannoli.md:158-171` |
| Default boot | **TECHO5 (slot B)**: `uboot_a` branches read `a1 00 00 54` / `80 01 00 54` = echo64's `SB` (TECHO5 default, `cannoli-boot-default.py techo5` was run); Vol+ at power-on starts Fire OS. Running kernel cmdline has `androidboot.slot_suffix=_b`, `bootreason=power_key` | SSH; `echo64_boards.h:44`; techo5-dot `docs/hardware-cannoli.md:64-65` |
| `uboot_a` form | valid shadowed FIT, payload sha256 matches the stored hash-1, unlock bytes still stock (`fd 7b bf a9 …`): `migrate`'s checks would accept it (class `SB`) | SSH `dd`+`sha256sum` |
| `misc` slot record | at 0x360: `00 'ABB' 01 ff fe` (raw; slot bytes A=`ff`, B=`fe`) | SSH |
| UBI | `mtd7` "ubi0" 0x1fac0000; 17 volumes, all dynamic: `uboot_a/b` 1032192, `tee1/2` 774144, `idme_nand` 258048, `persist` 5160960, `misc` 258048, `boot_a/b` 13676544, `system_a/b` 131088384, `cache` 5160960, `userdata` 204115968, `mcupm_a/b` 516096, `scp_a/b` 1290240; **0 free PEBs** | SSH `/sys/class/ubi` |
| `/data` | UBIFS `userdata`, 61.5 MB free (shared by Fire OS data, TECHO5 store) | SSH `df` |
| TECHO5 tools | no `ubiupdatevol`/`ubiblock` in the root filesystem's PATH (TECHO5's own tools write with `ubiblock update`, techo5-dot `docs/install-cannoli.md:284`; the binary must be named before a write); `/tmp` tmpfs 32 MiB; ~400 MB RAM available | SSH |
| Board SKU | amp **MAX98396** (3-0038), mic ADC **TLV320ADC5140** (4-004c), LEDs **LP5036** (0-0031), `tsl2540`, CPLD | SSH `/sys/bus/i2c/devices` |
| vs echo64 verified | echo64 verified cannoli on MAX98396 + AK5704 + IS31FL3246 (`README.md:14`). On echo1 the amp matches; **TLV320ADC5140 and LP5036 are unverified on cannoli** (mainline `tlv320adcx140` and `leds-lp50xx` paths exist, LP50xx verified only as LP5018 on churro) | |

## 3. Can an echo64-style image live next to TECHO5?

- There is no spare kernel volume: `boot_a` (Fire OS) and `boot_b` (TECHO5) are the only volumes
  U-Boot boots, UBI has 0 free PEBs, and changing the UBI layout is very risky and unnecessary.
  So OpenDot must **replace rooted Fire OS in slot A** (`boot_a` + `system_a`), exactly what
  `migrate` does. TECHO5 in slot B is untouched (its kernel, ramdisk, modules, firmware and adopted
  audio-algorithms all live in `boot_b` and `/data`).
- **Boot choice.** Two settings of the LEB-3 branches, both keep the other slot one Vol+ away:
  - **`SB` kept (TECHO5 default, OpenDot on Vol+)** — echo1 stays Jakub's working satellite after every
    reboot; every OpenDot boot needs Jakub to hold Vol+; a hung OpenDot is left by a plain power cycle.
  - **`SA` (OpenDot default, TECHO5 on Vol+)** — what `migrate` writes; allows remote OpenDot work, but
    any OpenDot hang or bad update leaves echo1 off the network until Jakub power-cycles holding Vol+.
- **What echo64's own updates would do.** `echo64-ota upgrade/add/del/flash-slot b` write `boot_b`/
  `system_b`, i.e. TECHO5. On echo1 OpenDot must never run them, and its own updater must refuse
  slot B.
- **Rule impact.** CLAUDE.md lists writes to `boot_a`/`system_a`/`uboot_a`, LEB-3 switches and removing
  Fire OS as very risky (risk-reviewer). TECHO5 stays bootable, so the "TECHO5 or Fire OS slot that
  boots" line is kept, but echo1 loses Fire OS and with it TECHO5's documented recovery path
  (re-running `install-cannoli.py` / `update-boot.py` from Fire OS in slot A; techo5-dot
  `docs/install-cannoli.md:376-388,465ff`). TECHO5's own in-place updates (from Home Assistant, inside `/data`) keep working. After stage 2
  TECHO5's `cannoli-boot-default.py` refuses echo1's `uboot_a` (it accepts only its two pinned images,
  techo5-dot `docs/install-cannoli.md:282-283`), and TECHO5's "TECHO5 only" steps must never run on echo1:
  its `slot-volumes` marker makes TECHO5 wipe and take `system_a`/`system_b` (`tools/linux/init-cannoli:148-164`,
  `docs/install-cannoli.md:438-449`).
- **Ways back that keep TECHO5.** firebreak's `stock` and `unlock` routes rewrite slot B too (TWRP or
  stock into `boot_b`/`uboot_b`, `select-a` into `misc`; `firebreak/firebreak/cannoli.py:1265-1289`,
  `firebreak/docs/cannoli.md:127,456-466`), so they are a last resort that loses TECHO5. Single-volume
  ways back: (a) from TECHO5 over SSH, `ubiblock update` of `boot_a`/`system_a`/`uboot_a` from a backup;
  (b) BL2 USB → firebreak's RAM U-Boot fastboot (which wrote `boot_b`/`uboot_b` on echo1,
  `firebreak-unlock.log:81-89`) → `fastboot flash uboot_a <backup>` only; no firebreak command is
  documented that reaches that fastboot without running a `stock`/`unlock` plan, and `fastboot flash
  uboot_a` has never run on echo1; (c) BL2 USB → RAM boot of a separate OpenDot **recovery FIT**
  (`mtd7` writable, UBI tools present, no automatic attach) → attach UBI by hand and `ubiupdatevol` one
  volume (the attach itself may scrub/move PEBs, accepted only
  in a recovery). echo64's `rescue` attaches `ubi0` before its shell (`scripts/stage1-init.sh:45-55`,
  `flasher/echo64.c:3427-3430`). Neither (b) nor (c) has run as a single-volume restore on echo1.

## 4. Staged plan

Common to every stage that changes echo1: Echo lock (`tools/echo-lock.sh … acquire`), `Start`/`Done`
on #1 with the way back, Jakub's go-ahead in the running thread, USB wires left on, nobody touches
power during a write.

### Stage 0 — fresh backups and a rehearsed way in (no flash writes)

- From TECHO5 over SSH (read-only `dd`/`sha256sum`), record sha256 of every volume and copy to the Mac
  the ones later stages write or depend on, **as they are now**: `uboot_a` (now `SB`), `boot_a`,
  `system_a`, `boot_b` (must match `builds/techo5-cannoli-boot_b.img`, sha256 `e2be51c6…`), `system_b`,
  `uboot_b`, `misc`, and a tar of TECHO5's store and settings in `userdata` (`/store/techo5`, Wi-Fi,
  keys). The older firebreak and `m0` copies predate the `SB` change and TECHO5's `boot_b`. Verify every
  copy's sha256 on the Mac against the unit's.
- Name the exact command for way back (b) (a fastboot-only entry into firebreak's RAM loader, or a
  small reviewed script around its BL2 upload) and rehearse it writing nothing: BL2 → RAM fastboot,
  `fastboot getvar` only (no kernel runs, so no UBI attach). Way back (c): RAM-boot the recovery FIT once and stop at its shell
  without attaching UBI (the stage-1 FIT cannot serve: its `mtd7` is read-only and it has no UBI tools).
  Power-cycle to TECHO5 and compare the sha256 list. Not `echo64 rescue`: it attaches `ubi0`.
- **Risk:** risky → `reviewer` (USB loader, reboots). **Jakub:** at the desk, power cycles.
  **Way back:** power cycle → TECHO5.

### Stage 1 — RAM-only boot of the OpenDot kernel over USB (no writes)

- **Tool:** `echo64 ramboot --board cannoli <opendot.itb>` (`flasher/echo64.c:3396-3425`; RAM U-Boot
  with echo64's EL3 handoff). Its RAM-only path writes nothing and does not validate the FIT, so flash
  safety rests on the FIT.
- **Requirements on Thread A's stage-1 FIT, checked before the boot:** `CONFIG_CMDLINE_FORCE=y` (as in
  echo64's config) without `ubi.mtd`; an initramfs with no `ubiattach` and no NAND mount (inspect the
  cpio: echo64's own `stage1-init.sh` attaches UBI and mounts `userdata` RW, `:46,103-131`); rootfs
  entirely in the initramfs; Wi-Fi credentials typed in RAM, never written; `mtd7` read-only in the
  stage-1 DTB.
- **Checks on the console (ttyGS0):** `/sys/class/ubi` empty; `cannoli-board-probe` picks MAX98396 +
  TLV320ADC5140 + LP5036; Wi-Fi, sound card, LEDs, thermal. Back in TECHO5, the stage-0 sha256 list
  (`misc`, `uboot_a`, `boot_a`, `boot_b`, …) must be unchanged.
- **Not tested here:** the NAND path through BL31's SiP entry, PSCI, OP-TEE (RAM boot skips BL31).
- **Risk:** risky → `reviewer`. **Jakub:** at the desk; unplug power 5 s, start the flasher, plug power
  in; power-cycle at the end. **Way back:** power cycle → TECHO5 (`SB` default). Nothing to undo.

### Stage 2 — OpenDot into slot A, TECHO5 stays the default

Prerequisites: stages 0 and 1 passed; a NAND FIT that passes echo64's validator (incl.
`/chosen/echo64,install-mode = <0>`, `flasher/echo64.c:1516-1518`) and a SquashFS ≤ ~24 MiB (TECHO5's
`/tmp` is 32 MiB and `migrate` stages there); a risk-reviewed procedure; Jakub's approval to remove
Fire OS.

1. **Dry run** (no flash writes): `echo64 migrate root@<echo1> --dry-run --keep-uboot --boot … --system …`;
   shows the frozen plan and whether `--ubiblock` is needed. Normal.
2. **`boot_a` + `system_a`** with `echo64 migrate --keep-uboot` (writes only these two, sha256 readback,
   detached session; `flasher/echo64.c:4069,4089-4091`). Fire OS is gone from here on. `uboot_a` is
   still `SB`: no button → TECHO5. A power cut during either write leaves slot A unreadable; TECHO5
   still boots; redo. Very risky → `risk-reviewer`.
3. **RAM probe of the exact new `uboot_a`** (unlock + `SB` branches + recomputed hash-1, made by our
   own tool from the stage-0 copy; no such image has run anywhere), the way TECHO5's `probe` does it
   (techo5-dot `docs/install-cannoli.md:274-279`): the candidate with its RAM `mtk_boot=fastboot`
   variant is loaded through BL2 and reports only the hook's decision over `fastboot getvar product`
   (`…-U` without a button = `boot_b`, `…-N` with Vol+ = `boot_a`). No kernel starts, nothing is written.
   It proves the candidate U-Boot starts and decides as expected; it does not prove the unlock or the
   AArch64 entry (step 5 does, attended, with TECHO5 one power cycle away). The probed image differs
   from the one written in step 4 only in the `mtk_boot` string and hash-1; both are pinned by sha256
   and the written one is derived from the probed one by exactly those bytes. Risky → `reviewer`.
4. **`uboot_a` write**: one full-volume update with sha256 readback and automatic write-back of the
   stage-0 image on mismatch (as echo64's agent does, `flasher/echo64.c:3048-3050`), from TECHO5 with the
   named UBI writer. Not atomic: the unlock bytes are in LEB 0 and hash-1 in LEB 3
   (`echo64_boards.h:10-18`). A power cut during the few seconds of the write leaves slot A's U-Boot
   unreadable, and with it the Vol+ hook and the path to TECHO5: only way back (b) or (c) of section 3.
   Very risky → `risk-reviewer`; Jakub at the desk with the wires connected. **Gate:** does not run
   until way back (b) or (c) has been shown on echo1 to reach a state where it could write `uboot_a`.
5. **First NAND boot of OpenDot:** power-on holding Vol+ (first use of the BL31 SiP path on this unit).
   OpenDot keeps its `/data` use small (61.5 MB free, shared with TECHO5), keeps previous FITs on the Mac,
   and comes up without `/data` if it does not mount (then root from `system_a` read-only, no try
   counter, a console/SSH-only maintenance mode, never a write to NAND). Then power-cycle without a button → TECHO5.

**Way back for stage 2:** OpenDot fails → power cycle without a button → TECHO5. Fire OS wanted back →
from TECHO5 write the stage-0 `boot_a`, `system_a`, `uboot_a`. `uboot_a` broken → way back (b)/(c).

### Stage 2b (optional, Jakub) — OpenDot as the default

Only after several attended healthy Vol+ boots. Flip the LEB-3 branches `SB` → `SA` with one atomic
`UBI_IOCEBCH` (`echo64-slot-ctl`'s method, verified on churro only, `README.md:35`), run from OpenDot.
Then TECHO5 needs Vol+, and a bad OpenDot kernel reboots into itself until someone holds Vol+.
Very risky → `risk-reviewer` (LEB-3 slot switch); Jakub at the desk for the first unattended boot.

### Stage 3 — updates

- **Under `SB`** every OpenDot boot is attended (Vol+), so automatic rollback and the "passed its boot
  and health trial" condition only exist inside attended sessions; updates are tested at the desk.
- **Rootfs A/B (under `SA`, or attended under `SB`):** OpenDot's initramfs mounts its root from
  `system_a` or `system_b` (`system_b` is the unused stock Fire OS copy, in the stage-0 backup) by its
  own record with a try counter in `/data`, falling back to the other volume when the tries run out. It
  never uses `androidboot.slot_suffix` (ignored under `CMDLINE_FORCE`, and it names U-Boot's slot, not
  OpenDot's). No U-Boot, `misc` or LEB-3 write is involved. First write to `system_b`: very risky →
  `risk-reviewer`, once. Later updates into the inactive `system_*` after the running one passed its
  trial: the CLAUDE.md exception, with the updater itself reviewed by `reviewer`.
- **Kernel (`boot_a`):** not A/B. Every new FIT passes stage 1 first; the `boot_a` write is very risky
  → `risk-reviewer`, Jakub reachable. Way back: power cycle (`SB`) or Vol+ (`SA`) → TECHO5 → rewrite
  `boot_a` from the previous FIT.
- **Never on echo1:** `echo64-ota upgrade|add|del|flash-slot b|set-default b` (they write TECHO5's
  slot B), TECHO5's `techo5-only` / `slot-volumes`, `cannoli-boot-default.py`, firebreak
  `stock`/`unlock` except as the last resort.

## Open points for Jakub

1. Remove rooted Fire OS from echo1's slot A (needed for any in-flash OpenDot; TECHO5's reinstall path
   from Fire OS goes with it): yes/no.
2. Default after stage 2: `SB` (TECHO5 default, OpenDot by Vol+; recommended), and whether stage 2b
   (`SA`) ever happens.
3. Kernel updates in place (no A/B kernel) while TECHO5 holds slot B; a full echo64-style A/B needs
   TECHO5 off echo1 (it also runs on the two other units).
4. Desk time: stage 0 rehearsal, stage 1, stage 2 steps 3-5.
