# Boot chain

This page describes the proposed slot A second stage on echo1. The [USB test unit](mainline-uboot.md) has a separate boot history and storage policy.

Labels: **[P]** read on echo1, **[S]** stated by source code or disassembly, **[A]** assumed.

## 1. The chain observed on echo1 in December 2026

`BootROM → BL2 (preloader) → BL31 (tee1/tee2) → vendor U-Boot (uboot_a) → FIT in boot_a or boot_b → Linux`

- The study reports an anti-rollback fuse on echo1 [P]. It does not establish an unbroken chain of trust through the modified loader.
- BL2 loads `uboot_a` because slot A has the higher priority in `misc` [S].
- firebreak's rooted `uboot_a` carries a button hook: TECHO5 changed it so that slot B is the default and Vol+ at power-on starts slot A, decided in RAM, nothing saved [P, S].
- The vendor U-Boot is still the one that loads and checks the boot image from the chosen slot [S].

Sources: [echo1 install without USB](echo1-no-usb.md) and the studies it links.

## 2. The vendor U-Boot stays

Decision 2026-12-18. Replacing it means writing `uboot_a`, and on a unit without USB a torn or rejected `uboot_a` cannot be repaired. OpenDot and TECHO5 leave the shared loader unchanged, including its existing bugs.

- OpenDot relies on the existing loader and button hook staying intact. With a working button read and no higher priority request, a cold start without buttons should still reach TECHO5 [S]. This is a recovery assumption.
- The loader still checks the selected boot image. Acceptance of an OpenDot image is unresolved (section 5).

## 3. How TECHO5 catches failures

From [techo5-dot](https://github.com/HuskerMinion/techo5-dot/tree/2b050a1) [S]:

- **Loader level.** There is no automatic fallback. A reset normally selects the default slot fixed in `uboot_a`. `panic=5` requests a reboot after a kernel panic. A hang needs a running watchdog that stops being fed or a power cycle. Vol+ needs a person at power-on. USB is unavailable on echo1.
- **Inside TECHO5:** `boot_b` holds the vendor kernel and a small TECHO5 ramdisk (`init-cannoli`) that changes rarely. The root file systems live on `userdata`. The ramdisk counts each start in `tries`; `boot.sh` marks the start healthy once the daemon has stayed up about 90 s and resets the count. With a spare root file system, an update can boot on trial and fall back. An in-place update may leave only the rescue ramdisk. After five failed starts in a row the ramdisk stays in a rescue environment (shell, SSH, firewall) until `techo5-retry`.
- **Weak spot:** the kernel and ramdisk in `boot_b` are not covered. If they break, Vol+ only helps if A still boots.

## 4. OpenDot: own U-Boot as a second stage

Decision 2026-12-18 (Jakub): OpenDot gets its own U-Boot, loaded from `boot_a` by the vendor U-Boot in place of a Linux kernel:

`vendor U-Boot → OpenDot U-Boot (boot_a) → OpenDot Linux`

The following goals remain open [A]. The proposed design still needs a loader acceptance test and a storage policy confined to A.

- **Kernel A/B.** Two kernels with a try count and fallback to the previous one, so kernel updates are covered, not only root file systems.
- **Boot count, mark-good and fallback** in one place, before Linux, as in WallView ([`mainline-uboot.md`](https://github.com/bzumik1/wallview/blob/main/docs/mainline-uboot.md), [`ota.md`](https://github.com/bzumik1/wallview/blob/main/docs/ota.md)).
- **Network and rescue paths** that do not depend on a working Linux.

The recovery path stays the same.

- If the second stage fails, a cold start without buttons should still reach TECHO5 under the assumptions in section 2.
- The default slot stays B on echo1; switching it is a `uboot_a` write and not allowed there.

## 5. Open questions

The unchanged vendor loader must accept the complete image within its 12,697,600-byte read. The second stage would also need read-only access to the kernel, a working watchdog, the correct firmware hand-off and a bounded trial mechanism confined to A. None of these requirements authorizes a write.
