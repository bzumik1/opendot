# echo1 install without USB

Status 2026-12-18: study only. Nothing was written to echo1. Two independent read-only studies ([Astra](research/echo1-no-usb-astra.md), [Neon](research/echo1-no-usb-neon.md)) answered the same question; this page holds where they agree, where they differ, and what follows. Neither study has been through `risk-reviewer` yet.

Jakub's constraint: echo1 is closed and has no USB wires on its test pads. Every step must recover on its own or after a power cut. A step that only USB could repair does not run on echo1 unless Jakub writes in the executing thread that the unit may be lost.

Question: how does the OpenDot image from [PR #4](https://github.com/bzumik1/opendot/pull/4) get into slot A over the network, so that echo1 returns to TECHO5 by itself or after a power cut if OpenDot does not come up?

Labels: **[P]** read on echo1, **[S]** stated by source code or disassembly, **[A]** assumed.

## 1. echo1 on 2026-12-18

| Item | State |
|---|---|
| Slot A | Rooted Fire OS 8349 in `boot_a`, `system_a`; `uboot_a` is firebreak's rooted U-Boot with TECHO5's button change [P] |
| Slot B | TECHO5 1.0.107 in `boot_b` (vendor ARMv7 kernel, TECHO5 ramdisk); its root file systems live on `userdata` [P] |
| Default | TECHO5. A power-on without buttons starts slot B; Vol+ held at power-on starts slot A for that one start only, decided in RAM, nothing saved [P, S] |
| UBI | 17 volumes, 0 free PEBs; no room for new volumes [P] |
| Way back today | A cold start without buttons should select TECHO5 if the loader, button read, storage and boot metadata still work [A] |

Details and sources: [echo1 boot plan](research/echo1-boot-plan.md) (historical, it assumed USB).

## 2. Where both studies agree

- **Never write `uboot_a` on echo1** [S]. Switching the default slot, applying echo64's unlock or replacing the loader all write `uboot_a`, and the unlock and the image hash sit in different eraseblocks, so no single atomic UBI operation covers them. A torn or rejected `uboot_a` leaves no way back without USB. This rules out `echo64 migrate` (unless the loader write is skipped), `cannoli-boot-default.py`, and `echo64-slot-ctl` on echo1.
- **Never write `misc`, `uboot_b`, `boot_b`, TECHO5's store, BL2, TEE, SCP, MCUPM, IDME, raw MTD or the UBI layout.** TECHO5 is the only reachable fallback while slot A is experimental.
- **TECHO5 stays the default.** Write only `boot_a` and `system_a`, one at a time, from running TECHO5 over SSH, with a detached writer, SHA-256 readback and a check of the protected volumes after each step. Fire OS is gone after this; restoration requires verified backups and a reachable, tested writer in TECHO5.
- **The trial is one attended start.** Jakub holds Vol+ at power-on, then releases it. A reset should reach TECHO5 under the assumptions above. A hang may need a cold start. Never cut power during an uncertain write.
- **There is no remote one-shot boot into slot A** [S]. `reboot recovery` and the `misc` try counter do not reach slot A through the button hook, and the counter's behaviour at zero is unknown.
- **No `kexec` from TECHO5 into OpenDot** [S]. TECHO5's vendor kernel is ARMv7 and built without `CONFIG_KEXEC`.
- **The early PR #4 image was unsuitable for echo1** [S]. See section 4.

## 3. Where they differ: will the vendor loader start our image?

echo1's `uboot_a` still checks the signature of the boot image in slot A [S]. echo64 removes that check by writing `uboot_a`, which is ruled out above, so an ordinary unsigned image would most likely be rejected.

- **Astra:** stop. Prove on another, USB-recoverable cannoli with the identical loader and 8349 firmware that the unchanged loader accepts an OpenDot boot image, and that a rejected or broken slot A still leaves slot B reachable. Only then echo1.
- **Neon** reported a 12,697,600-byte read limit and proposed an alternative image format. The study expected an ordinary boot error to request a reset. Neither loader acceptance nor recovery was demonstrated on hardware.

**Decision for this study.** Stop before any write. Prove the loader and recovery path on separately authorized, recoverable hardware first. A successful USB RAM run does not exercise the vendor NAND path.

## 4. What changed after the studies

Both studies reviewed an early version of [PR #4](https://github.com/bzumik1/opendot/pull/4). The merged [Buildroot image](buildroot.md) now includes stage 1 inside the kernel, resets on early failures, marks flash partitions read-only and reads TECHO5 settings from read-only storage. It waits for Wi-Fi association before DHCP and uses a health-gated watchdog. A local check for a listening SSH port still cannot prove authenticated access from another machine.

The complete image including FIT overhead must fit 12,697,600 bytes. The RAM dry-run image is for the USB test unit only. Check the exact packaged image separately.

## 5. Outstanding gates

The [project rules](../CLAUDE.md) and [coordination board](https://github.com/bzumik1/opendot/issues/1) apply. Jakub agreed in principle to replace rooted Fire OS while retaining TECHO5. This leaves the exact procedure, independent reviews, restoration rehearsal and attended trial outstanding. It does not authorize risking the unit or using another Echo.

Keep the loader, boot metadata, B and shared data unchanged. Exclude automatic slot switching, TECHO5-only conversion and blind retries. Prove the recovery path after an interrupted A update and verify watchdog behavior and remote reachability. The proposed [second stage](boot-chain.md) depends on the same acceptance and recovery gates.
