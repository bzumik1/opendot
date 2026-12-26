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

## 5. Second-stage feasibility on echo1

This assessment uses the Phase 0 snapshot of 2026-12-18. Later [USB test unit results](mainline-uboot.md) cover a separate boot path. They do not prove entry through the vendor loader on echo1.

**Verdict.** There is room for a second stage. The [Phase 0 build](https://github.com/bzumik1/opendot/pull/8) already provides an offline prototype of the board port. Its boot policy cannot be used unchanged on echo1. Keep TECHO5 as the button-free default. No attended trial follows from these checks.

### 5.1 Entry and recovery

The [vendor acceptance question](echo1-no-usb.md#3-where-they-differ-will-the-vendor-loader-start-our-image) is still open. An arm64 Image header describes how to enter the payload. It establishes nothing about the vendor's signature check.

The original offline study of the backed-up 8349 loader reports that the normal A path sets `bootimage_size` to `0xc1c000` and passes it to the UBI read [S]. The command loop records a failure and advances to the next command unless interrupted. If `bootm` returns an ordinary error, the next command requests a reset. A hang may never reach it. The live loader, reset and subsequent button selection were not tested.

The vendor loader chooses the outer slot first. On an ordinary restart into B, OpenDot never runs and cannot count that restart, mark a trial good or retry A. Fallback to an earlier OpenDot version can happen on **the next attended A start**. Recovery into TECHO5 relies on a separate path.

### 5.2 Board support and remaining work

At upstream U-Boot v2026.10 [S], [Kconfig](https://github.com/u-boot/u-boot/blob/5508406582f6f7120dce0c4b3059819a41788db2/arch/arm/mach-mediatek/Kconfig#L140-L151) has an arm64 MT8518 target (Cortex-A53) and no MT8519 target (Cortex-A55). [MT8518 init](https://github.com/u-boot/u-boot/blob/5508406582f6f7120dce0c4b3059819a41788db2/arch/arm/mach-mediatek/mt8518/init.c) provides a pattern for discovering DRAM from the DT. The MT8519 needs its own memory map, reserved ranges, device tree and peripheral setup. [Phase 0 at a9b8520](https://github.com/bzumik1/opendot/tree/a9b852010441b9da9235d504e7db478a0c6ed853/bootloader/u-boot) adds those pieces and a position-independent arm64 build. Verify the actual entry exception level, relocation, stack and reserved regions under the vendor hand-off.

| Area | Source and CI evidence [S] | Required evidence before use |
|---|---|---|
| SPI NAND | Upstream [SNFI](https://github.com/u-boot/u-boot/blob/5508406582f6f7120dce0c4b3059819a41788db2/drivers/spi/mtk_snfi_spi.c) provides raw transfers. The [SPI NAND core](https://github.com/u-boot/u-boot/blob/5508406582f6f7120dce0c4b3059819a41788db2/drivers/mtd/nand/spi/core.c#L1571-L1579) initializes on-die ECC. Cannoli needs controller BCH. Phase 0 imports MediaTek `mtk-snand` with 1024-byte sectors, 8-byte FDM, bad-block marker swap and writes disabled. | Confirm chip ID, inherited clocks and pinmux, sampling delay, erased-sector handling and ECC against known-good Linux reads, including bad blocks. |
| UBI | [Board code](https://github.com/bzumik1/opendot/blob/a9b8520/bootloader/u-boot/src/board/opendot/cannoli/cannoli.c#L110-L167) rejects writable MTD before attach, uses VID offset 2048 and requires read-only UBI. [UBI init](https://github.com/u-boot/u-boot/blob/5508406582f6f7120dce0c4b3059819a41788db2/drivers/mtd/ubi/build.c#L773-L790) enforces read-only mode. | Verify 4096-byte data offset, 258,048-byte logical eraseblocks (LEBs), volume identity and bounded reads. Any geometry mismatch or attach error must end the attempt. |
| Watchdog | [MediaTek driver](https://github.com/u-boot/u-boot/blob/5508406582f6f7120dce0c4b3059819a41788db2/drivers/watchdog/mtk_wdt.c#L74-L147) matches the `mt6589-wdt` fallback, stops the timer at probe and caps the timeout at 15,984 ms. Phase 0 requests autostart at 15,000 ms and watchdog reset. | Measure the gap at probe, the longest UBI scan and verification, and the gap through kernel entry. Test stalls at each boundary. Bound retries and reset on terminal errors. |
| Console | UART0 at 921600 is for a wired test unit. Phase 0 has networking disabled and can leave a prompt on failure. | echo1 has no accessible UART or USB. Eliminate prompt waits. Pass the decision and error status in RAM via `/chosen` for Linux to report. Early hangs may leave no retrievable log. No flash log or network rescue is available. |

### 5.3 BL31 and secondary CPUs

Keep [echo64 patch 0006](https://github.com/bzumik1/opendot/blob/b6b1f89/buildroot/board/cannoli/echo64/patches/mt8519-612/0006-arm64-mt8519-bl31-sip-aarch64-boot.patch) from echo64 `c5a3c40` in Linux [S]. The primary CPU entering arm64 code does not establish the execution state BL31 will select for secondary CPUs. Without the MediaTek notification, BL31 v1.6 can start those CPUs in AArch32 on PSCI `CPU_ON`.

Leave secondary CPUs parked in U-Boot and preserve the firmware and minidump reservations. Enter Linux with the kernel DTB in `x0`. The patch saves that pointer at `0x444f0020`, cleans the cache line and issues `MTK_SIP_KERNEL_BOOT` with a continuation address and the AArch64 flag. It restores the pointer before normal kernel startup. Leave this call to Linux alone. Verify all four CPUs online at EL2 and repeated warm and cold boots before considering a change of ownership. echo64 reports success on cannoli. That result does not cover this extra loader.

### 5.4 Size and storage

Both CI archives passed their SHA-256 manifests. Sizes below are file lengths [S].

| File | Bytes | Interpretation |
|---|---:|---|
| Phase 0 `u-boot.bin` at `a9b8520` | 336,320 | Includes its 8,384-byte control DTB. Leaves 12,361,280 bytes before any outer FIT overhead. |
| Phase 0 `u-boot-ram-bringup.bin` | 242,008 | Diagnostics only. No SPI NAND or UBI. |
| [PR #4](https://github.com/bzumik1/opendot/pull/4) Linux FIT at `b6b1f89` | 11,296,968 | Two copies total 22,593,936 bytes before U-Boot. |
| PR #4 SquashFS | 6,512,640 | One kernel FIT and root file system total 17,809,608 bytes. |

The **complete outer FIT** must fit the 12,697,600-byte read, including padding. The [volume capacity](research/echo1-boot-plan.md) of 13,676,544 bytes and Phase 0's 921,600-byte binary build check answer different questions. Check runtime memory separately, including BSS, stacks, relocation and the Linux DTB.

[Phase 0's slot reader](https://github.com/bzumik1/opendot/blob/a9b8520/bootloader/u-boot/src/board/opendot/cannoli/cannoli.c#L232-L327) opens `boot_a` or `boot_b`. With the second stage in A this would read its own container again or reach TECHO5. The [dual-slot design](https://github.com/bzumik1/opendot/pull/7) assumes OpenDot controls both pairs of volumes and uses `cache` for the committed choice. Neither assumption holds here.

One possible layout [A] keeps a stable second stage in `boot_a` and two independent kernel/rootfs pairs inside the existing dynamic `system_a`. Of its 508 LEBs, reserve two for redundant records and 253 per pair (65,286,144 bytes each). This requires a new bounded reader, authenticated manifests covering each pair, and a [stage-1 init](https://github.com/bzumik1/opendot/blob/b6b1f89/buildroot/board/cannoli/echo64/scripts/stage1-init.sh#L59-L90) that can mount the selected range. The referenced init mounts a whole SquashFS volume. Replacing the whole volume during an update would endanger both copies. Prove isolated updates and power-loss recovery before adopting this layout. No repartitioning or new UBI volume is assumed.

### 5.5 Where the try count lives

**Never use `misc`.** Leave the vendor slot metadata, `cache`, `userdata` and B alone. Separate the durable committed choice from the transient attempt count.

- [Phase 0](https://github.com/bzumik1/opendot/blob/a9b8520/bootloader/u-boot/src/board/opendot/cannoli/opendot_ab.c#L179-L252) uses TOPRGU `NONRST_REG2` bits 15:8 for state and 19:16 for a saturating failure count. Retention and ownership across the full echo1 vendor and TECHO5 path remain unverified. A power cut can lose the request. A volatile counter cannot guarantee a durable retry limit.
- For echo1 [A], start with **one trial**. Only Linux would publish a new committed generation after verified health, using two independently recoverable records in `system_a`. Keep the old pair valid throughout. An uncommitted candidate on disk alone must never trigger a trial.
- A one-use request would need a proven hand-off that survives until entry into A and is consumed before attempting the candidate. A lost request selects the committed pair. Reject stale or ambiguous requests. With no valid committed record or no loadable pair, request reset. The button-free path must still reach TECHO5.
- There is **no proven request channel** through this vendor path. If scratch state cannot be trusted, disable automatic trials. A persistent decrement before kernel entry would need a reviewed writer before Linux, which conflicts with the read-only U-Boot design. A Linux-only counter cannot count a kernel that never starts.

### 5.6 Alternative and next evidence

The [stock ARMv7 kernel lacks kexec](research/echo1-no-usb-astra.md#why-network-migration-alone-is-insufficient). A future arm64 stage-1 kernel could reuse Linux's NAND and UBI drivers and consume a durable request before `kexec` [A]. It still needs initial loader acceptance, a working watchdog across both kernels, CPU shutdown and restart through BL31, and proof that peripherals can be reinitialized. No measurement yet establishes lower cost or reliable recovery.

Reuse the Phase 0 prototype for any separately approved work on a recoverable test unit. First prove vendor entry and return to the default on failure, then read-only NAND equivalence, watchdog coverage, four-core Linux startup and interruption of every update and trial transition. The size measurements alone authorize no hardware work.
