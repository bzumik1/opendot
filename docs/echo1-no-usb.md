# echo1 install without USB

Status 2026-12-18: study only. Nothing was written to echo1. Two independent read-only studies ([Astra](research/echo1-no-usb-astra.md), [Neon](research/echo1-no-usb-neon.md)) answered the same question; this page holds where they agree, where they differ, and what follows. Neither study has been through `risk-reviewer` yet.

Jakub's constraint: echo1 is closed and has no USB wires on its test pads. Every step must recover on its own or after a power cut. A step that only USB could repair does not run on echo1 unless Jakub writes in the executing thread that the unit may be lost.

Question: how does the OpenDot image from [PR #4](https://github.com/bzumik1/opendot/pull/4) get into slot A over the network, so that echo1 returns to TECHO5 by itself or after a power cut if OpenDot does not come up?

Labels: **[P]** read on echo1, **[S]** stated by source code or disassembly, **[A]** assumed.

## 1. echo1 today

| Item | State |
|---|---|
| Slot A | Rooted Fire OS 8349 in `boot_a`, `system_a`; `uboot_a` is firebreak's rooted U-Boot with TECHO5's button change [P] |
| Slot B | TECHO5 1.0.107 in `boot_b` (vendor ARMv7 kernel, TECHO5 ramdisk); its root file systems live on `userdata` [P] |
| Default | TECHO5. A power-on without buttons starts slot B; Vol+ held at power-on starts slot A for that one start only, decided in RAM, nothing saved [P, S] |
| UBI | 17 volumes, 0 free PEBs; no room for new volumes [P] |
| Way back today | Power cut without buttons returns to TECHO5 [S] |

Details and sources: [echo1 boot plan](research/echo1-boot-plan.md) (historical, it assumed USB).

## 2. Where both studies agree

- **Never write `uboot_a` on echo1** [S]. Switching the default slot, applying echo64's unlock or replacing the loader all write `uboot_a`, and the unlock and the image hash sit in different eraseblocks, so no single atomic UBI operation covers them. A torn or rejected `uboot_a` leaves no way back without USB. This rules out `echo64 migrate` (unless the loader write is skipped), `cannoli-boot-default.py`, and `echo64-slot-ctl` on echo1.
- **Never write `misc`, `uboot_b`, `boot_b`, TECHO5's store, BL2, TEE, SCP, MCUPM, IDME, raw MTD or the UBI layout.** TECHO5 is the only reachable fallback while slot A is experimental.
- **TECHO5 stays the default.** Write only `boot_a` and `system_a`, one at a time, from running TECHO5 over SSH, with a detached writer, SHA-256 readback and a check of the protected volumes after each step. Fire OS is gone after this; the backups of `boot_a` and `system_a` restore it from TECHO5 over SSH.
- **The trial is one attended start.** Jakub holds Vol+ at power-on, then releases it. Any failure that resets the board lands in TECHO5; a power cut without buttons always does.
- **There is no remote one-shot boot into slot A** [S]. `reboot recovery` and the `misc` try counter do not reach slot A through the button hook, and the counter's behaviour at zero is unknown.
- **No `kexec` from TECHO5 into OpenDot** [S]. TECHO5's vendor kernel is ARMv7 and built without `CONFIG_KEXEC`.
- **PR #4 is not ready for echo1** [S]. See section 4.

## 3. Where they differ: will the vendor loader start our image?

echo1's `uboot_a` still checks the signature of the boot image in slot A [S]. echo64 removes that check by writing `uboot_a`, which is ruled out above, so PR #4's image as built today would most likely be rejected.

- **Astra:** stop. Prove on another, USB-recoverable cannoli with the identical loader and 8349 firmware that the unchanged loader accepts an OpenDot boot image, and that a rejected or broken slot A still leaves slot B reachable. Only then echo1.
- **Neon:** found a way to build `boot_a` so the unchanged loader accepts it, using the same class of flaw firebreak already uses on this unit, and measured a loader read limit of 12,697,600 bytes for `boot_a` (the image would be about 11.4 MiB). Verified offline only, never run on hardware. If the loader rejects it, the loader resets, and with TECHO5 the default that start ends in TECHO5.

Coordinator's reading: Neon's fallback argument holds as long as `uboot_a` is untouched and slot B is the default. The cost of a rejection is the lost Fire OS, which the backups restore. Whether to try it on echo1 or prove it on a second unit first is Jakub's decision after `risk-reviewer`.

## 4. Changes PR #4 needs before echo1

Found by both studies unless marked.

1. **Stage 1 must not wait for USB.** On any failure, echo64's stage-1 init loops in a rescue shell on the USB gadget while the watchdog keeps being fed, so echo1 would never return to TECHO5. Log to the kernel log and reset instead.
2. **Leave TECHO5's data alone.** Do not mount `userdata` read-write from the untested kernel; copy what is needed (Wi-Fi, SSH keys, host key) into RAM, or skip `userdata` entirely. Astra also asks for UBI attached read-only and all MTD partitions read-only in the trial DTB.
3. **Reachability.** Factory MAC from IDME so DHCP and discovery behave as under TECHO5 (Neon); `wpa_supplicant` control directory, driver, wait for association before DHCP, logs kept (Neon); a pinned Dropbear host key and key-only login.
4. **A watchdog that checks health.** Today the watchdog is fed unconditionally. One supervisor across both init stages, a bounded grace period (both propose about 180 s), then feed only while Wi-Fi and SSH work; `CONFIG_WATCHDOG_NOWAYOUT=y` (Neon). Astra prefers an acknowledgement from the Mac over a local check.
5. **Boot image that the loader reads whole.** At most 12,697,600 bytes (Neon, [S] by disassembly), with the stage-1 initramfs inside the kernel image if the boot image is built the way Neon describes.

## 5. Not allowed on echo1

Everything in the first two bullets of section 2, plus: switching the default to slot A, `echo64-ota` (it targets slot B), TECHO5's `techo5-only` or `slot-volumes`, a read-write `userdata` mount from OpenDot, and blind retries after a failed write.

## 6. What Jakub decides

1. Replacing rooted Fire OS in slot A with OpenDot (backups restore it from TECHO5).
2. Whether the loader-acceptance question is first answered on a second, USB-recoverable unit (Astra) or tried directly on echo1 with `uboot_a` untouched (Neon).
3. Being present for the Vol+ start, and cutting power if needed.

Before any of that: the PR #4 changes of section 4, `reviewer` and `risk-reviewer` on them and on the exact write procedure.

## 7. Next

- Fix PR #4 per section 4.
- Own U-Boot as a second stage: see [boot chain](boot-chain.md). It travels the same path into `boot_a` and depends on the same loader-acceptance answer.
