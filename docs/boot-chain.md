# Boot chain

Status 2026-12-18: decisions and design, nothing built. How the Echo Dot 5 (cannoli) starts, which parts OpenDot owns, how failures are caught, and why OpenDot gets its own U-Boot as a second stage instead of replacing the vendor one.

Labels: **[P]** read on echo1, **[S]** stated by source code or disassembly, **[A]** assumed.

## 1. The chain today

`BootROM → BL2 (preloader) → BL31 (tee1/tee2) → vendor U-Boot (uboot_a) → FIT in boot_a or boot_b → Linux`

- Each stage checks the signature of the next, anchored in eFuses. echo1's anti-rollback eFuse is burnt [P].
- BL2 loads `uboot_a` because slot A has the higher priority in `misc` [S].
- firebreak's rooted `uboot_a` carries a button hook: TECHO5 changed it so that slot B is the default and Vol+ at power-on starts slot A, decided in RAM, nothing saved [P, S].
- The vendor U-Boot is still the one that loads and checks the boot image from the chosen slot [S].

Sources: [echo1 install without USB](echo1-no-usb.md) and the studies it links.

## 2. The vendor U-Boot stays

Decision 2026-12-18. Replacing it means writing `uboot_a`, and on a unit without USB a torn or rejected `uboot_a` cannot be repaired. It does not hold OpenDot back:

- It runs for a moment at power-on, then nothing of it remains in memory. It has no network.
- Its code does not change, so a start that works today keeps working. OpenDot and TECHO5 take no updates from Amazon, so nothing rewrites it.
- Its bugs stay unfixed. Using them needs physical access to the Echo, which gives full control anyway.
- Because it lives in a volume OpenDot never writes, it is the guarantee that a power cut always reaches TECHO5.

## 3. How TECHO5 catches failures

From [techo5-dot](https://github.com/HuskerMinion/techo5-dot/tree/2b050a1) [S]:

- **Loader level:** no automatic fallback. The default slot is fixed in `uboot_a`; a slot that hangs is reset by the watchdog (`panic=5`) into the same default slot. The way out is Vol+ (a person) or USB.
- **Inside TECHO5:** `boot_b` holds the vendor kernel and a small TECHO5 ramdisk (`init-cannoli`) that changes rarely. The real systems are two root file systems on `userdata`. The ramdisk counts each start in `tries`; `boot.sh` marks the start healthy once the daemon has stayed up about 90 s and resets the count. An update goes into the spare root file system and boots on trial; if it never becomes healthy, the previous one comes back. After five failed starts in a row the ramdisk stays in a rescue environment (shell, SSH, firewall) until `techo5-retry`.
- **Weak spot:** the kernel and ramdisk in `boot_b` are not covered. If they break, only Vol+ into the other slot remains.

## 4. OpenDot: own U-Boot as a second stage

Decision 2026-12-18 (Jakub): OpenDot gets its own U-Boot, loaded from `boot_a` by the vendor U-Boot in place of a Linux kernel:

`vendor U-Boot → OpenDot U-Boot (boot_a) → OpenDot Linux`

What it adds over the TECHO5 pattern:

- **Kernel A/B.** Two kernels with a try count and fallback to the previous one, so kernel updates are covered, not only root file systems.
- **Boot count, mark-good and fallback** in one place, before Linux, as in WallView ([`mainline-uboot.md`](https://github.com/bzumik1/wallview/blob/main/docs/mainline-uboot.md), [`ota.md`](https://github.com/bzumik1/wallview/blob/main/docs/ota.md)).
- **Network and rescue paths** that do not depend on a working Linux.

What it does not change:

- It lives in slot A, so a broken OpenDot U-Boot is the same case as a broken boot image today: the power cut and TECHO5 as default are the way back.
- The default slot stays B on echo1; switching it is a `uboot_a` write and not allowed there.

## 5. Open questions

1. Does the unchanged vendor U-Boot start an OpenDot image from `boot_a` at all? Same gate as for Linux, [echo1 install without USB](echo1-no-usb.md) section 3. Nothing below runs before it is answered.
2. Read limit for `boot_a`: 12,697,600 bytes by disassembly [S]; U-Boot plus everything it needs must fit, and if the kernels live elsewhere it must read them from UBI itself.
3. MT8519 is not in upstream U-Boot; MT8518 is the closest relative [A]. Needed: UART (none reachable on echo1, so logs go to RAM or flash), SPI NAND, UBI, watchdog, and the hand-off to BL31 that echo64's kernel patch `0006` does from Linux.
4. Where the try count lives: a file in a UBI volume of slot A, never `misc` (shared with the loader).
5. Whether a stable stage-1 kernel and initramfs that `kexec` into a newer kernel is the cheaper route to kernel A/B. Untested on MT8519; the decision above stands until it is measured.
