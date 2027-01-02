# Mainline U-Boot for cannoli (MT8519)

Development results on the USB test unit include NAND boot, both Linux slots, both bootloader slots, trials and watchdog fallback (sections 3.12–3.16, December 2026). Later sections also describe planned behavior. See [project status and recovery limits](recovery-limits.md) for the distinction. The earlier tests did not involve `echo1`.

Terms: Until December 2026 `CLAUDE.md` called `echo1` "the development Echo"; since then that name means the bench unit, which this document calls the USB test unit. The **USB test unit** in this document is one of Jakub's other two units. This is a historical label. Its USB wiring was disconnected on 19 December 2026. [Current access and recovery limits](recovery-limits.md#current-bench-access) apply throughout this document. Do not assume UART access. Section 3.7 records the wiring used for bring-up. `CLAUDE.md` says those units are not touched without Jakub's approval in your own thread, so every hardware step on it (Phases 1–6) needs that approval in the executing thread, on top of the reviews in section 7.1.

Tracking issue: #6.

Labels:
- **[P]** read on an Echo.
- **[S]** stated by source code or disassembly, by firebreak's notes, or by inspection of a local backup image.
- **[A]** an assumption or a design choice. Check it on hardware, or against the pinned upstream commit, before relying on it.

Read with [Buildroot](buildroot.md), [FIT signatures](fit-signatures.md) and [upstream](upstream.md). The repository rules are in [CLAUDE.md](../CLAUDE.md).

## Summary

- **Goal.** A clean, source-built mainline U-Boot `v2026.10` for `cannoli`, with no vendor blobs in the repository. The layout follows WallView: `bootloader/u-boot/`, `tools/build-bootloader.sh`, reproducible output and `SHA256SUMS`.
- **Two entry paths, one binary.**
  - **Second stage.** OpenDot U-Boot is built with an arm64 `Image` header, so a vendor U-Boot or echo64's RAM boot can start it like a Linux kernel. This needs no write to `uboot_a`/`uboot_b`. In `boot_a` (Phase 4a) it is a bring-up and verification harness only, **not Design A**: `boot_a` then holds U-Boot instead of slot A's kernel FIT, and a vendor U-Boot that picks `boot_b` bypasses OpenDot U-Boot.
  - **First stage after BL2.** The same `u-boot.bin` goes into a BL2-compatible FIT in `uboot_*`. Only on the USB test unit, Phase 4b or later. Design A's dual-slot A/B over `boot_a`/`boot_b` needs this mode.
- **NAND is read-only in U-Boot**, enforced by five defence-in-depth layers (section 5.2). Layer 4 (UBI `ro_mode`) follows from layer 2, so four of them are independent.
  - Mainline has no driver that reads `cannoli`'s NAND as it is written: the controller's BCH ECC, 1024-byte sectors and an 8-byte FDM.
  - The read path therefore comes from MediaTek's standalone `mtk-snand` driver (`mtk-openwrt/u-boot`, commit `99042fe2`, GPL-2.0 OR BSD-3-Clause), with an MT8519 entry added.
- **A/B rollback (Design A).**
  - The slot record is stored twice, in `cache` LEB 0 and LEB 1. Only Linux writes it, both copies one after the other, each with an atomic LEB change (`UBI_IOCEBCH`).
  - A one-shot trial state lives in a TOPRGU scratch register.
  - U-Boot hands its decision to Linux through `/chosen`.
  - U-Boot never writes NAND.
- **Bring-up** runs in Phases 0–6, each with hard pass/fail gates. Phase 0 is offline. Phases 1–3 boot U-Boot from RAM. The first NAND write of a U-Boot is Phase 4, on the USB test unit.

## 1. Component ownership

`BootROM → BL2 → TF-A BL31 + OP-TEE → (SCP, MCUPM started by BL2) → U-Boot → Linux 6.12 → stage-1 initramfs → Buildroot + opendot-agent`

| # | Stage | Level | Stored in | Today | OpenDot |
|---|---|---|---|---|---|
| 0 | BootROM | on-die | mask ROM | MediaTek, closed | stays; cannot change |
| 1 | BL2 (preloader) | secure | raw MTD `brhgptlk_0..3`, four one-block copies at `0x0`, `0x100000`, `0x200000`, `0x300000` [S] | MediaTek/Amazon, closed | **stays stock, never written**; `read-only` in every DT |
| 2 | TF-A BL31 v1.6 | EL3 | `tee1`/`tee2`; `atf@43000000`, 192 KiB [S] | closed | stays stock. Its SiP call `MTK_SIP_KERNEL_BOOT` (`0x82000115`) and PSCI 1.x are part of the platform contract |
| 2b | OP-TEE | S-EL1 | `tee1`/`tee2`; `optee@43040000`, 3 MiB [S] | closed | stays stock; `/firmware/optee` stays in the DT |
| 3 | SCP (tinysys), MCUPM | own cores | `scp` FIT (`0x00280000` and `0x48000000`), `mcupm` FIT (`0x0c540000`) | closed; **loaded by BL2** before BL31 and U-Boot start [S] | stays stock. OpenDot U-Boot loads neither |
| 4 | **U-Boot** | NS-EL2 expected [A] | `uboot_a`/`uboot_b`, 4 LEBs each; or `boot_a` as a second stage (Phase 4a harness only, not Design A) | Amazon's U-Boot (rooted on `echo1`) | **mainline v2026.10, built from source** |
| 5 | **Linux 6.12** with echo64 patches 0001–0021, as a FIT | NS-EL2 after the SiP call | `boot_a`/`boot_b`, 53 LEBs, at most `0xD0B000` B [S] | built from source (PR #4) | written by Linux only, inactive slot only |
| 6 | Stage-1 initramfs (echo64 `stage1-init.sh`) | EL0 | inside the FIT, loaded at `0x52000000` | built from source | picks `system_<slot>` from `androidboot.slot_suffix` |
| 7 | **Buildroot rootfs + Rust `opendot-agent`** | EL0 | `system_a`/`system_b`, 508 LEBs, SquashFS through `ubiblock` | built from source | written by Linux only, inactive slot only |
| — | `idme_nand` (1 LEB), `persist` (20 LEBs) | — | UBI | factory calibration | **read-only for every OpenDot component** (section 6) |
| — | `misc` (1 LEB) | — | UBI | bootloader message, slot priority | OpenDot U-Boot neither reads nor writes it |
| — | `cache` (20 LEBs) | — | UBI | unused by OpenDot | holds the Design A slot record in LEB 0 and LEB 1 (section 5.3) |
| — | `userdata` (791 LEBs) | — | UBI | shared with TECHO5 | read-write from Linux, as today |

Stages 0–3 and the factory data stay as they are. Stages 4–7 become fully open source.

### 1.1 UBI geometry [S, arithmetic checked]

- **PEB:** 256 KiB (`0x40000`). `ubi0` is `0x1fac0000` B = 2027 PEBs.
- **Page:** 4096 B. **Sub-page:** 2048 B.
- **Header offsets:** erase-counter header at 0, VID header at 2048, data from 4096.
- **LEB size:** 262144 − 4096 = **258048** (`0x3F000`). `boot_a`'s limit, `0xD0B000`, is exactly 53 × 258048. The 4-LEB `uboot_*` volume is 1,032,192 B.
- **Bad-block table:** a vendor table of 8 blocks at `0x1fe00000–0x20000000`, outside `ubi0`. U-Boot never writes it and keeps its bad-block list in RAM only.
- **No `ubi part` options needed.** `ubi part ubi0 2048` gives VID offset 2048 and data offset 4096.
- **EC and VID headers in one I/O unit, as U-Boot sees it.** Linux wrote the image with 2048-byte sub-pages, so there the VID header at 2048 sits in a sub-page of its own (`hdrs_min_io_size = 2048`). `mtk-snand` registers its MTD device without sub-page support (`subpage_sft` stays 0 in `mtk-snand-mtd.c` at `99042fe2`) [S], so U-Boot's UBI uses `hdrs_min_io_size = writesize = 4096`. Then `vid_hdr_offset + UBI_VID_HDR_SIZE` = 2112 ≤ 4096, and `io_init()` switches UBI to read-only by itself (`drivers/mtd/ubi/build.c:777` at `v2026.10`) [S]. This is a bonus lock, not one of the five layers.
- **On hardware [P], Phase 2 Run 2 (section 3.8).** U-Boot's read-only attach found 2027 good PEBs, 0 bad and 0 corrupted, LEB size 258048, minimum and maximum I/O unit 4096, VID header offset 2048, 17 user volumes and 1 internal one, with the LEB counts of the table below. `ubi0: MTD device 8 is write-protected, attach in read-only` is the layer-2 path of the next bullet.
- **Without that bonus lock UBI still cannot write.** If a later `mtk-snand` reported 2048-byte sub-pages, the check above would not fire, but `io_init()` also sets `ro_mode` whenever the MTD device lacks `MTD_WRITEABLE` (layer 2), and in `ro_mode` UBI refuses every write, erase, scrub and wear-levelling move (`ubi_io_write()` returns `-EROFS`).

| Volume | LEBs | U-Boot access | Linux access (OpenDot) |
|---|---|---|---|
| `uboot_a/b` | 4 | none (BL2 loads it) | write only from Phase 4b, on the USB test unit |
| `tee1/2`, `scp_a/b`, `mcupm_a/b` | 3, 5, 2 | none | never |
| `idme_nand`, `persist` | 1, 20 | none | read-only |
| `misc` | 1 | none | none |
| `boot_a/b` | 53 | **read** the FIT of the chosen slot | `ubiupdatevol`, inactive slot only |
| `system_a/b` | 508 | none | `ubiupdatevol`, inactive slot only |
| `cache` | 20 | **read** LEB 0 and LEB 1 | atomic LEB change of LEB 0 or LEB 1 only |
| `userdata` | 791 | none | read-only; the kernel's [write guard](buildroot.md#writes-to-nand) refuses a read-write mount, except in the [opt-in build](writable-userdata.md) |

## 2. Upstream baseline and driver readiness

**Pin.**
- U-Boot `v2026.10`: tag object `a58e2b7a`, commit `5508406582f6f7120dce0c4b3059819a41788db2`, released 2026-10-05.
- The commit is the same on `source.denx.de` and on `github.com/u-boot`.
- The build clones the tag with `--depth 1` and fails unless `git rev-parse HEAD` is the pinned commit. It does not use forge archives, because their bytes are not stable.
- Once the release tarball can be fetched, `u-boot-2026.10.tar.bz2` and its SHA-256 go into `docs/upstream.md`.

**Why mainline.** Mainline already has device-model drivers for UART, watchdog, I2C, the USB gadget (`mtu3`), the USB PHY (`tphy`) and the MediaTek clock and pinctrl frameworks. UBI, FIT and fastboot are maintained there and get security fixes. The vendor trees don't help: the `mtk-openwrt` fork has no MT8519 support, and Amazon's tree is not available.

### 2.1 Readiness matrix (inspected at `v2026.10`) [S unless marked]

| Area | Mainline state | What MT8519 needs |
|---|---|---|
| Arch (`arch/arm/mach-mediatek/`) | The mt8518 pattern exists (`init.c`: `dram_init` from the DT, `reset_cpu`) | New `TARGET_MT8519` (ARM64, `POSITION_INDEPENDENT`), which also selects `LINUX_KERNEL_IMAGE_HEADER`. No `ARMV8_MULTIENTRY`: BL31 holds CPUs 1–3. No `ARMV8_SWITCH_TO_EL1`, no `ARMV8_PSCI`, no `ARMV8_SPIN_TABLE`. `CFG_SYS_SDRAM_BASE` lives in `include/configs/mt8519.h`; it is not a Kconfig symbol |
| Serial (`serial_mtk.c`) | `mediatek,mt6577-uart` matches. The baud clock is index 0, the fixed `clk26m`; the `bus` clock is optional | **Works with no clock driver.** `bootph-all` on `uart0`, `clk26m` and `soc`. `BAUDRATE=921600`. `DEBUG_UART_MTK` at `0x11002000`, 26 MHz |
| **SPI-NAND** | **Not usable.** `drivers/mtd/nand/spi/` supports only on-die ECC and has no hook for an external engine. `drivers/spi/mtk_snfi_spi.c` does raw transfers of at most `0x80` B, with no ECC. Nothing matches `mediatek,mt7986-snand` | Import `drivers/mtd/mtk-snand/` from `mtk-openwrt/u-boot` (branch `mtksoc`, `99042fe2`) and add an MT8519 entry (section 2.2) |
| UBI | Maintained; read-only mode as described in section 1.1 | `MTD_UBI`, no fastmap, no UBIFS |
| Watchdog (`mtk_wdt.c`) | The `mediatek,mt6589-wdt` fallback matches. Probe stops the watchdog. The timeout is capped at 15,984 ms. Reset goes through `SWRST` | `WDT_MTK`, `WATCHDOG_AUTOSTART`, `WATCHDOG_TIMEOUT_MSECS=15000`, `SYSRESET_WATCHDOG`. Preferred over PSCI reset, because BL31 v1.6's PSCI reset is unverified |
| Reboot mode | No `syscon-reboot-mode` driver in U-Boot | The board code reads and clears `0x10007024 & 0xf` directly |
| I2C4 (`mtk_i2c.c`) | Register layout `mt_i2c_regs_v3` exists. The driver always uses DMA (second range `0x11000480`). **Both clocks are mandatory** | `mt8519_soc_data {regs_v3, dma_sync = 0, ltiming_adjust = 1}`, compatible `mediatek,mt8519-i2c`. i2c0–i2c3 are `disabled` in U-Boot's DT, because MCUPM shares i2c1 with the PMIC and the driver has no `enable-multi-user` |
| Vol+ through the CPLD | `cpld45575` register `0xF0` at I2C address `0x08`: active-low, bit 2 is Vol+, bit 3 is Vol−. Only Vol+ is held when `(v & 0x0c) == 0x08` | Board code takes three reads 20 ms apart, and all three must agree. Any I2C error counts as not pressed |
| Clocks | Framework in `clk-mtk.c` (`CLK_GATE_SETCLR`, `NO_SETCLR`, `NO_SETCLR_INV`, parent flags); mt8188 and mt7986 are the models | Phase 1: none, except the gate-only `clk-mt8519.c` of the Phase 1 USB build (section 3.7), which knows only the eight USB gates. Phase 2: extend it with the other gates in section 2.3, reusing the IDs from `mt8519-clk.h` |
| Pinctrl | `pinctrl-mtk-common` V1: per-base field tables (`i_base`), the DT `pinmux` property, `bias_set_v1` | Phase 2: `pinctrl-mt8519.c` with 109 pins and 9 register bases named as in the DT `reg-names`. Mode register at `0x300 + (pin / 8) * 0x10`, 4 bits per pin; direction `0x000`, output `0x100`, input `0x200`. Pull and drive tables come from echo64's Linux driver; how Linux's `bias_set_combo` maps onto `bias_set_v1` is unverified [A] |
| USB fastboot (optional, development only) | `mtu3` matches `mediatek,mtu3` and already supports `mediatek,force-vbus` and forced device mode. `phy-mtk-tphy` matches `generic-tphy-v2`. The DM core powers a device's `power-domains` | Implemented early, in the Phase 1 USB build (section 3.7): a power-on-only driver for `mediatek,mt8519-power-controller` with SSUSBX only, the USB gates, and patch `0005`, which clears `OTG_SEL` as echo64 patch 0001 does, because `ssusb_set_force_mode()` does not. **Boot only, never `FASTBOOT_FLASH`** |
| EFI, network, bootstd | Not needed | Disabled: `EFI_LOADER=n`, `NO_NET=y`, `BOOTSTD=n` |

### 2.2 The `mtk-snand` port

- **Source.** Copy `drivers/mtd/mtk-snand/*` unchanged into `bootloader/u-boot/src/` at `99042fe2`, with its licence headers. OpenDot's changes go on top as patches, so the difference from MediaTek's code stays reviewable. Both are recorded in `docs/upstream.md`.
- **New `SNAND_SOC_MT8519` capability:**
  - `sector_size = 1024`, `max_sectors = 8`;
  - `fdm_size = 8`, **`fdm_ecc_size = 8`**, `fifo_size = 64`;
  - `bbm_swap = true`, `empty_page_check = true`;
  - `mastersta_mask = NFI_MASTERSTA_MASK_7986`;
  - spare sizes from `mt7986_spare_sizes`, ECC from `mt7986_ecc_caps` and `mt7986_ecc_regs`. The DT confirms the ECC block is MT7986-compatible.
- **Compatible:** `mediatek,mt8519-snand`.
- **Unknown timing.** `latch_lat` and `sample_delay` are not known. Read back the values BL2 leaves in the registers, or start from MT7986's [A]. echo64's Linux SNFI patch 0007 does not set them either: its `mt8519_snand_caps` has the same sector, FDM, FIFO, BBM-swap, empty-page and spare-size fields as patch `0003`, and `spi-mtk-snfi` has no latch or sample-delay field [S]. **Phase 2 Run 2 [P] (section 3.8):** with MT7986's `latch_lat` 0 and `sample_delay` 40, as patch `0003` sets them, the probe, the UBI attach and twelve whole-volume reads finished without a single ECC error, so these values read this part. BL2's own values were not read.
- **Flash chip [P], Phase 2 Runs 1 and 2 (section 3.8).** Micron `MT29F4G01ABBFD`: `READ ID` answers `2c 35` after the dummy byte. `mtk-snand-ids.c` at `99042fe2` lists only its 3.3 V twin `MT29F4G01ABAFD` (`0x34`), so patch `0009` adds it (below). With patch `0009`, Run 2's probe reported `SPI-NAND: MT29F4G01ABBFD (512MB)`.
- **`MT29F4G01ABBFD` [S].** U-Boot `v2026.10` `drivers/mtd/nand/spi/micron.c` gives the 1.8 V part (`0x35`) exactly the entry of the 3.3 V part (`0x34`): `NAND_MEMORG(1, 4096, 256, 64, 2048, 40, 1, 1, 1)` (SLC, 4096-byte pages, 256 OOB bytes, 64 pages or 256 KiB per block, 2048 blocks or 512 MiB, at most 40 bad blocks, one plane, one LUN, one target), `NAND_ECCREQ(8, 512)`, the quad-I/O read, x4 program and x4 update op variants, `SPINAND_HAS_CR_FEAT_BIT` and the 8-bit Micron ECC status. The family is M70A. Patch `0009` therefore copies the `0x34` line of `mtk-snand-ids.c`: `SNAND_ID(SNAND_ID_DYMMY, 0x2c, 0x35)`, `SNAND_MEMORG_4G_4K_256` (4096 + 256 bytes, 64 pages, 2048 blocks, one plane, one die), `snand_cap_read_from_cache_quad` and `snand_cap_program_load_x4`, no die select. The dummy cycles match U-Boot's `spinand` op variants for the part: 8 for the x1, x2 and x4 output reads (one byte on one line), 4 for dual I/O `0xBB` (one byte on two lines) and 4 for quad I/O `0xEB` (two bytes on four lines). One UBI LEB is 256 KiB − 2 × 4 KiB = 252 KiB (section 1.1). With the `SNAND_SOC_MT8519` data of patch `0003`, `mtk-snand` lays the page out as 4 sectors of 1024 bytes with 64 spare bytes each (in `mt7986_spare_sizes`), 8 of them FDM and 56 for parity; `mtk_ecc_setup()` takes 14 parity bits per corrected bit for a 1032-byte message, so it picks the largest MT7986 strength not above 56 × 8 / 14 = 32: **24 bits per 1 KiB sector**, 42 parity bytes [S, arithmetic], well above the part's 8 bits per 512 bytes. Run 2 read every stock volume it tried with this setup and no ECC error [P], which a different stock strength would not allow.
- **Quad enable versus continuous read [S, effect A].** `mtk_snand_setup()` sets bit 0 of the configuration register `0xB0` whenever it chose a quad read or program op (`mtk_snand_qspi_control()`), and clears it otherwise. That is the quad-enable bit of GigaDevice and Winbond parts. On the M70A parts, bit 0 of `0xB0` is Continuous Read: U-Boot's and Linux's `micron.c` mark them `SPINAND_HAS_CR_FEAT_BIT` and clear the bit (`MICRON_CFG_CR`) in `micron_spinand_init()`, and Micron parts need no quad-enable bit. With `quad-spi` in the DT, upstream `mtk-snand` therefore turns Continuous Read on for `0x34` and `0x35` alike, and patch `0009` kept the `0x34` behaviour. **[P], Phase 2 Run 2 (section 3.8):** reads decode with the bit set, with no ECC, VID header or EC header error. **Patch `0012` (Phase 4b PR #17):** `struct snand_flash_info` gets a `flags` field, and `SNAND_F_NO_QE_BIT` marks the M70A entries, `MT29F4G01ABAFD` (`0x34`), `MT29F4G01ABBFD` (`0x35`) and `MT29F8G01ADAFD` (`0x46`), the same set that `micron.c` marks `SPINAND_HAS_CR_FEAT_BIT` (`0x47` is not in the `mtk-snand` table). For those parts `mtk_snand_setup()` calls `mtk_snand_qspi_control(snf, false)` even when it chose quad ops, so `mtk_snand_config_feature()` clears bit 0 of `0xB0` if it is set (BL2 or the power-up default) and writes nothing if it is already clear, as `micron_spinand_init()` does. The quad read (`0xEB`) and x4 program-load opcodes stay selected: Micron parts run quad I/O without a quad-enable bit. Every other part keeps the upstream behaviour. U-Boot and Linux now leave the part in the same state, Continuous Read off. **[A]:** that the reads still decode with the bit clear, as they do under Linux's `micron.c`, is to confirm on the USB test unit before the first NAND write; and the bit is a volatile feature bit, not an array write, until this is checked against the `MT29F4G01ABBFD` datasheet, so a full power cut still ends every boot that ran `nand-probe` (bench order, section 3.8).
- **Erased sectors.** Tolerate them the way echo64 patch 0011's `fixup_empty_sectors` does: at most 3 zero bits.
- **Write path.** Program and erase sit behind a new `CONFIG_MTK_SPI_NAND_WRITE`, default `n`. It is never enabled (section 5.2, layer 3).
- **U-Boot DT.** One controller node with both register ranges. The `partitions` node must be its **direct child**, because `add_mtd_partitions_of` looks under `mtd->dev`:

```dts
/delete-node/ &snfi;
/delete-node/ &bch;
snand@11018000 {
    compatible = "mediatek,mt8519-snand";
    reg = <0 0x11018000 0 0x1000>, <0 0x11019000 0 0x1000>;
    reg-names = "nfi", "ecc";
    quad-spi;
    partitions { /* the 8 partitions, every one read-only, ubi0 included */ };
};
```

- **Why a binding of its own.** Linux (echo64) describes the controller as two nodes: `snfi`, bound by `spi-mtk-snfi`, with its own clocks and `nandc_pins_default` pinmux, and `bch`, the ECC engine it references through `nand-ecc-engine`. U-Boot's `mtk-snand` wants one node with both ranges, found by `reg-names = "nfi", "ecc"` (`dev_read_addr_name()`), and takes no clocks and no pinctrl [S]. The two DTs therefore diverge on purpose:
  - `mediatek,mt8519-snand` is matched only by U-Boot's `mtk-snand`. Linux never sees it, because Linux boots with the FIT's own DTB, not U-Boot's control DTB.
  - The U-Boot node inherits the NFI, ECC and SNFI pad clocks and the NAND pinmux (pins 22–27, mode 2) that BL2 leaves on after it reads `uboot_*` [A, checked in Phase 2 by reading the gate and mode registers before the first access]. Phase 2 adds `clocks` and `pinctrl-0` only if a later driver needs them.

### 2.3 Clock gates and pinmux (from echo64's Linux drivers) [S]

Infracfg_ao gates are set/clear registers; a set bit gates the clock. The set/clear/status offsets are:
- bank 2: `0x80` / `0x84` / `0x90`;
- bank 3: `0x88` / `0x8c` / `0x94`;
- bank 4: `0xa4` / `0xa8` / `0xac`;
- bank 6: `0xd0` / `0xd4` / `0xd8`.

| Clock (DT index) | Gate | Parent |
|---|---|---|
| UART0 `0x0b` | bank 2 bit 22 | `uart_sel`: topckgen `0x040` bit 16 |
| NFI `0x30` / ECC `0x31` | bank 6 bit 1 / bit 2 | `nfi1x_sel`: topckgen `0x0b0` [2:0] |
| NFI hclk `0x32` | bank 6 bit 3 | `axi_sel` |
| SNFI pad `0x35` | bank 6 bit 16 | `spinfi_bclk_sel`: topckgen `0x0b0` [10:8] |
| I2C4 main (`imp_iic_wrap_peri` 1) | bit 1 of the plain register at `0x11009e00` (`imp_iic_wrap_peri` at `0x11009000`, offset `0xe00`; bit 0 is I2C3); a set bit gates the clock | `infra_ao_i2c_pwr_bclk` (bank 4 bit 5) ← `i2c_pwr_sel` (topckgen `0x0d0` [2:0]) |
| I2C DMA `0x18` (`infra_ao_ap_dma`) | bank 3 bit 18 | `axi_sel` |
| USB `0x03` / `0x33` / `0x34` | bank 2 bit 8 / bank 6 bit 9 / bank 6 bit 11 | — |
| USB refs `0x6e` / `0x6f` / `0x7a` | topckgen `0x104` bits 22 and 23, and `0x360` bit 0; inverted (a set bit means on) | — |

Linux marks the I2C4 and I2C DMA gates critical. `i2c_pwr_sel` can choose 26 MHz, `sys_26m_d2`, `univpll3_d8/d4` or `syspll2_d8`, so the Phase 3 clock driver reads the mux instead of a fixed-clock stand-in guessing the rate.

The rows above, and the rest of this subsection, were checked against echo64's Linux `clk-mt8519.c`, `clk-mt8519-imp_iic_wrap_peri.c`, `clk-mt8519-imp_iic_wrap_ao.c`, `dt-bindings/clock/mt8519-clk.h` and `mt8519.dtsi` as committed in `buildroot/board/cannoli/echo64/` on this repository's `main` [S]:
- **Topckgen muxes.** Each 32-bit `CLK_CFG` register holds four 8-bit fields, with set and clear registers at +4 and +8. A field is a mux in its low bits and a power-down (`PDN`) gate at bit 7 of the field; a set bit gates the clock (`MUX_GATE_CLR_SET_UPD`). `0x0B0`: `nfi1x_sel` [2:0] with PDN bit 7, `spinfi_bclk_sel` [10:8] with PDN 15, `ecc_sel` [17:16] with PDN 23, `gcpu_sel` [26:24] with PDN 31. `0x0D0`: `i2c_pwr_sel` [2:0] with PDN bit 7.
- **NFI parents.** `nfi1x_sel`: `clk26m`, `univpll3_d4`, `syspll4_d2`, `syspll2_d4`, `univpll2_d4`, `syspll1_d4`, `syspll_d7`, `syspll2_d2`. `spinfi_bclk_sel`: `clk26m`, `univpll2_d8`, `univpll3_d8`, `syspll1_d8`, `syspll4_d2`, `syspll2_d4`, `univpll2_d4`, `univpll3_d4`. The NFI and NFIECC bus clocks both hang off `nfi1x_sel`, the SNFI pad clock off `spinfi_bclk_sel`; `ecc_sel` feeds no NFI gate in the Linux driver, so the guard of section 3.8 does not check bit 23.
- **`i2c_pwr_sel` parents**, by mux value: 0 `clk26m` (26 MHz), 1 `sys_26m_d2` (13 MHz), 2 `univpll3_d8` (`univpll` / 5 / 8), 3 `univpll3_d4` (`univpll` / 5 / 4), 4 `syspll2_d8` (`mainpll` / 3 / 8). `i2c_ao_sel` (`0x0A0` [10:8]) has the same list.
- **`univpll`.** apmixedsys at `0x1000C000`, `CON0` `0x208`, `CON1` `0x20C`, power `0x214`. `CON1` holds the PCW in [21:0] (22 bits, 8 of them integer) and the post-divider in [26:24] (divide by 2^n). Linux computes the rate as 26 MHz × PCW / 2^14, rounded up, then divided by 2^n and rounded up. The driver carries no fixed `univpll` rate, so the rate of parent 3 is not in the source. **[P], Phase 2 Run 2 (section 3.8):** `CON1` reads `0x00180000`, so PCW `0x180000` and post-divider field 0 (divide by 1): `univpll` runs at 26 MHz × `0x180000` / 2^14 = 2496 MHz, which makes `univpll3_d4` 124.8 MHz and `univpll3_d8` 62.4 MHz; the second parent of `uart_sel`, `univpll2_d8` (`univpll` / 6 / 8), is then 52 MHz, the usual MediaTek fast UART clock. `opendot-i2c4-clk` reads `CON1` and the I2C4 guard computes the rate from it (section 3.8).
- **I2C controller.** echo64's Linux patch 0004 matches `mediatek,mt8519-i2c` to `mt8519_compat`: `mt_i2c_regs_v3`, `pmic_i2c` 0, `dcm` 0, `auto_restart` 1, `aux_len_reg` 1, `timing_adjust` 1, `dma_sync` 0, `ltiming_adjust` 1, `apdma_sync` 0, 36-bit DMA. `i2c4` in `mt8519.dtsi` has `clock-div = <1>` and the clocks `imp_iic_wrap_peri 1` (`main`) and `infracfg_ao 0x18` (`dma`); the cannoli DTS adds no `clock-frequency` (100 kHz default), `mediatek,have-pmic` or `mediatek,use-push-pull`. U-Boot's `mtk_i2c` has only three per-SoC fields, `regs`, `dma_sync` and `ltiming_adjust`, and patch `0008` sets them to `mt_i2c_regs_v3`, 0 and 1, as Linux does. U-Boot enables auto restart for every SoC, never sets push-pull, always writes `DCM_EN` to disable DCM, and always divides the source clock by 4 (`I2C_DEFAULT_CLK_DIV`) instead of searching for a divider as Linux does.

The SSUSBX power domain:
- control register `0xE3C`; status bit 11 at `0xEEC`/`0xEF0`;
- SRAM power-down bit 8, acknowledge bit 12;
- INFRA bus protection: set `0x42C`, clear `0x430`, status `0x428`. Step 1 is bit 15, step 2 is bits 12 and 13.

| Function | Pins | Mode |
|---|---|---|
| I2C4 (`0x401`, `0x501`) | 4, 5 | 1 |
| NAND | 22–27 | 2 |
| Action button | 41 | GPIO, active-low |
| Power LED | 64 | GPIO |
| CPLD interrupt | 86 | GPIO |

## 3. Repository layout, build and offline gates

### 3.1 Layout (WallView conventions)

```
bootloader/
  Containerfile
  u-boot/
    configs/opendot_cannoli_defconfig
    dts/mt8519-amazon-cannoli-u-boot.dtsi
    fragments/dev.config
    fragments/fastboot.config
    patches/0001-arm-mediatek-add-mt8519-target.patch
    patches/0002-board-amazon-cannoli.patch
    patches/0003-mtd-mtk-snand-kconfig-and-makefile.patch
    patches/0004-mtd-mtk-snand-add-mt8519.patch
    patches/0005-i2c-mtk-add-mt8519.patch
    patches/0006-board-amazon-cannoli-opendot-boot-decision.patch
    trial-patches/
    src/drivers/mtd/mtk-snand/                 from mtk-openwrt/u-boot 99042fe2, unchanged
    src/include/dt-bindings/clock/mt8519-clk.h Phase 2, from echo64
    src/drivers/clk/mediatek/clk-mt8519.c      Phase 2
    src/drivers/pinctrl/mediatek/pinctrl-mt8519.c   Phase 2
    src/drivers/power/domain/mt8519-power-domain.c  Phase 3
    its/opendot-uboot.its                      BL2 FIT template, no vendor data
tools/build-bootloader.sh
tools/pack-uboot-fit.sh                        local only; reads the user's own backup
```

- **DTS, one source of truth.** At build time, copy echo64's `mt8519.dtsi`, `mt8519-amazon-common.dtsi` and `mt8519-amazon-cannoli.dts` from `buildroot/board/cannoli/echo64/dts/` into `arch/arm/dts/`. U-Boot includes `mt8519-amazon-cannoli-u-boot.dtsi` automatically. `OF_UPSTREAM=n`.
- **Alternative considered:** Buildroot's `BR2_TARGET_UBOOT`, which would reuse the PR #4 container and Bootlin's toolchain. Rejected for now. A separate script keeps bootloader builds and their trial variants independent of the image, as in WallView. It can be revisited once the port is stable.

### 3.2 Defconfig (`opendot_cannoli_defconfig`)

Every symbol exists in `v2026.10` except the ones the patches add: `TARGET_MT8519` and the `MTK_SPI_NAND*` symbols.

```
CONFIG_ARM=y
CONFIG_ARCH_MEDIATEK=y
CONFIG_TARGET_MT8519=y
CONFIG_TEXT_BASE=0x44e00000
CONFIG_POSITION_INDEPENDENT=y
CONFIG_COUNTER_FREQUENCY=13000000
CONFIG_NR_DRAM_BANKS=1
CONFIG_SYS_MALLOC_LEN=0x2000000
CONFIG_SYS_MALLOC_F_LEN=0x8000
CONFIG_DEFAULT_DEVICE_TREE="mt8519-amazon-cannoli"
# CONFIG_OF_UPSTREAM is not set
CONFIG_SYS_LOAD_ADDR=0x48200000
CONFIG_ENV_IS_NOWHERE=y
CONFIG_ENV_SIZE=0x1000
CONFIG_LTO=y
CONFIG_CC_OPTIMIZE_FOR_SIZE=y
CONFIG_HAS_BOARD_SIZE_LIMIT=y
CONFIG_BOARD_SIZE_LIMIT=921600
# CONFIG_LOCALVERSION_AUTO is not set
CONFIG_BAUDRATE=921600
CONFIG_DM_SERIAL=y
CONFIG_MTK_SERIAL=y
CONFIG_FIT=y
CONFIG_FIT_SIGNATURE=y
CONFIG_CMD_BOOTI=y
CONFIG_BOARD_LATE_INIT=y
CONFIG_OF_BOARD_SETUP=y
CONFIG_BOOTDELAY=-2
CONFIG_AUTOBOOT_KEYED=y
# CONFIG_AUTOBOOT_KEYED_CTRLC is not set
CONFIG_MTD=y
CONFIG_DM_MTD=y
CONFIG_MTD_PARTITIONS=y
CONFIG_MTK_SPI_NAND=y
CONFIG_MTK_SPI_NAND_MTD=y
# CONFIG_MTK_SPI_NAND_WRITE is not set
CONFIG_MTD_UBI=y
# CONFIG_MTD_UBI_FASTMAP is not set
# CONFIG_CMD_UBIFS is not set
CONFIG_WDT=y
CONFIG_WDT_MTK=y
CONFIG_WATCHDOG_AUTOSTART=y
CONFIG_WATCHDOG_TIMEOUT_MSECS=15000
CONFIG_SYSRESET=y
CONFIG_SYSRESET_WATCHDOG=y
CONFIG_NO_NET=y
CONFIG_CLK=y
CONFIG_DM_I2C=y
CONFIG_SYS_I2C_MTK=y
# CONFIG_EFI_LOADER is not set
# CONFIG_BOOTSTD is not set
# CONFIG_TOOLS_MKEFICAPSULE is not set
```

- **`LINUX_KERNEL_IMAGE_HEADER`** is a hidden bool, so `TARGET_MT8519` selects it. The 64-byte arm64 `Image` header starts at `_start` (`0x44e00000`), and its first word is a `b` past the header into U-Boot's startup code (`reset`), so the same `u-boot.bin` also works when BL2 jumps straight to `0x44e00000` [A, checked in Phase 0 by decoding that branch].
- **Size budget:** at most 921,600 B (900 KiB). The stock 8349 payload is 988,520 B, inside a 991,232 B FIT, inside the 1,032,192 B volume [S]. Estimated sizes (not measured): 380–480 KiB in Phase 1, 450–560 KiB in Phase 2, 550–700 KiB in Phase 3.
- **Phase 2 adds:** `PINCTRL`, `PINCONF`, `PINCTRL_MT8519`. `CLK`, `DM_I2C` and `SYS_I2C_MTK` are in the defconfig since Phase 3 PR C, for the guarded Vol+ read of the main build (section 3.10).
- **`fragments/dev.config`:** `CMD_UBI`, `CMD_PSTORE` and a UART prompt (`BOOTDELAY=2`). UBI stays read-only through all five layers of section 5.2. Since PR #17 the defconfig has `AUTOBOOT_KEYED=y` with empty `AUTOBOOT_DELAY_STR` and `AUTOBOOT_STOP_STR` (section 3.11), which no key on the console can match, so `BOOTDELAY=2` alone would count down without a way to stop it: the fragment must also carry `# CONFIG_AUTOBOOT_KEYED is not set`, or set `CONFIG_AUTOBOOT_STOP_STR`, for the UART prompt to be reachable.
- **`fragments/fastboot.config`** (Phase 3): `POWER_DOMAIN`, `PHY`, `PHY_MTK_TPHY`, `USB`, `DM_USB_GADGET`, `USB_MTU3`, `USB_GADGET`, `USB_FUNCTION_FASTBOOT`, `CMD_FASTBOOT`, `FASTBOOT_BUF_ADDR=0x48200000`. **Never** `FASTBOOT_FLASH`. The RAM-only `fragments/phase1-usb.config` (section 3.7) already carries the same USB set, with its buffer at `0x47000000`.
- **Never in any build:** `ENV_IS_IN_UBI`, `ENV_IS_IN_MTD`, `CMD_SAVEENV`, `BOOTCOUNT_ENV`, `CMD_NAND`, `CMD_MTD`, `MTD_UBI_FASTMAP`, `FASTBOOT_FLASH`, `MTK_SPI_NAND_WRITE`.
- **Boot environment:** `fdt_high=0xffffffffffffffff`, `initrd_high=0xffffffffffffffff`. The board code does the slot decision and the load (section 5.5). No `bootcmd` touches NAND beyond that read.

### 3.3 `tools/build-bootloader.sh`

The script follows WallView's `tools/build-bootloader.sh` and runs inside `bootloader/u-boot/Containerfile`:
- the same pinned `ubuntu:24.04@sha256:b70dd3c4…` base as `buildroot/Containerfile`;
- packages: `bc bison flex build-essential gcc-aarch64-linux-gnu libssl-dev openssl python3 git device-tree-compiler`;
- for byte-identical toolchains, pin a `snapshot.ubuntu.com` date or a checksummed cross toolchain.

Steps:

1. `UBOOT_TAG=v2026.10`. Clone with `--depth 1`, then check `rev-parse HEAD` against the pinned commit.
2. Copy `src/` and the echo64 DTS over the tree. Apply `patches/*.patch`, then `UBOOT_TRIAL_PATCH` files, with `git apply`.
3. `export TZ=UTC LC_ALL=C SOURCE_DATE_EPOCH=$(git log -1 --format=%ct)`, with fixed `KBUILD_BUILD_USER`/`KBUILD_BUILD_HOST` and an empty `.scmversion`.
4. `make opendot_cannoli_defconfig`. If `UBOOT_FRAGMENT` is set, append it, run `olddefconfig`, and fail when any fragment line is missing from `.config`.
5. `make CROSS_COMPILE=aarch64-linux-gnu-`. Copy `u-boot.bin`, `u-boot`, `u-boot.dtb` and `u-boot.config` to `OUT_DIR`, then write `SHA256SUMS`.
6. `tools/check-uboot-fit-signature.sh` requires `FIT`, `FIT_SIGNATURE`, `RSA`, `RSA_VERIFY` and `SHA256` in the main build's `.config`, and the signature check linked into its code. With `OPENDOT_FIT_PUBKEY=<name>.crt` and the expected `OPENDOT_FIT_PUBKEY_SHA256`, the script also writes `OUT_DIR/production/u-boot-signed.bin`: the main build's code with the public key in its control DTB, `required = "conf"` ([FIT signatures](fit-signatures.md)).

### 3.4 Offline gates (Phase 0, container only, never flashed)

1. **Entry:** `readelf -h u-boot` shows `0x44e00000`, and `_start` is at `0x44e00000`. The first word of `u-boot.bin`, at `_start`, is an arm64 `b` whose target lies past the 64-byte `Image` header, inside the image (U-Boot's `reset`), and the `Image` magic `ARM\x64` is at offset 56.
2. **Size:** `u-boot.bin` ≤ 921,600 B, enforced by `BOARD_SIZE_LIMIT`. `__bss_end` stays below `0x44F40000`. `POSITION_INDEPENDENT` defaults `INIT_SP_RELATIVE` to `y`, which puts the pre-relocation stack, early malloc and global data **above** `__bss_start`, growing down from `__bss_start + SYS_INIT_SP_BSS_OFFSET` (`0x80000` by default); that top stays below `0x47000000`, the start of echo64's stock fastboot buffer. Because it is only a default, the gate asserts `CONFIG_INIT_SP_RELATIVE=y` in `.config` and a non-empty `CONFIG_SYS_INIT_SP_BSS_OFFSET`, and fails otherwise.
3. **DTB:** the DTB appended to `u-boot.bin` equals `u-boot.dtb` (`cmp` at the size of `u-boot-nodtb.bin`). Then assert:
   - `snand` has `reg-names` `nfi` and `ecc`;
   - all 8 partitions exist, and each one, `ubi0` included, has `read-only`;
   - only `uart0`, `snand` and `i2c4` are enabled;
   - `uart0` and `clk26m` carry `bootph-all`;
   - `/reserved-memory` is complete (section 4.1).
4. **Read-only:** scan `.config` for the forbidden symbols, and `nm u-boot` shows no NAND program or erase symbols.
5. **Memory clearance:** a script parses the DTB and asserts that none of these windows intersects a `reserved-memory` range:
   - U-Boot before relocation: `[0x44e00000, max(__bss_end, __bss_start + SYS_INIT_SP_BSS_OFFSET))`;
   - the relocation window;
   - `loadaddr` + `0x7C00000`;
   - the FIT load addresses `0x40200000`, `0x46000000` and `0x52000000`.
6. **Reproducibility:** two clean builds in fresh directories give the same `SHA256SUMS`.
7. **Decision logic:** host unit tests of `od_decide()` (section 5.5) cover every OD_STATE × fail count × key × record-validity combination, `max_fail` values outside 1..7 included, and the counter's saturation at 15. The record's golden vectors are shared with the Rust `bootctl` code.
8. **BL2 container:** `tools/pack-uboot-fit.sh` (section 3.5; since then replaced by `opendot-uboot pack`, see [Updating U-Boot over Wi-Fi](uboot-wifi-ota.md#using-it)) produces a FIT whose structure matches the stock one property for property, except the payload and its hashes. `anti-rollback-version` must be exactly 2.

### 3.5 The BL2 FIT container

BL2 loads `uboot_*` as a FIT [S]:
- `/images/kernel-1`: `type = "kernel"`, `arch = "arm64"`, `os = "linux"`, `compression = "none"`, `load = entry = <0x44e00000>`;
- `/configurations/conf-1`: `anti-rollback-version = <2>`.

**The eFuse rule.** Before it starts a TEE, U-Boot, SCP or MCUPM image, BL2 compares the FIT's `anti-rollback-version` with the eFuse. It refuses an image that declares less, and **burns the eFuse up to an image that declares more** ([S], firebreak changelog, read from the bootloader code on 2026-12-13). Every stock build declares U-Boot 2. Therefore:

- **`anti-rollback-version = <2>`, never higher.** A higher value is a one-way eFuse burn. A lower one is refused.
- `tools/pack-uboot-fit.sh` runs only on the Mac. It reads the stock `uboot_a` FIT from the user's own backup under `~/.local/share/firebreak-backups/`, only to copy its structure: node and property names, hash algorithms, any signature or seal node. It never copies the vendor payload. The output stays outside the repository.
- The repository holds only `its/opendot-uboot.its`, with no vendor data.
- Whether BL2 on an unlocked `cannoli` accepts a FIT whose payload is not Amazon's, and under which seal, is the Phase 4 gate (Q2b). firebreak's rooted `uboot_a` runs on unlocked units, and the Phase 4b FIT of this script, with the stock structure and OpenDot's payload, started from `uboot_a` (section 3.12). The plain template of `opendot-uboot pack`, with one hash and no signature node, has not run on an Echo.
- **The `os` value.** The stock `uboot_a` FIT names `linux`, read once from a local backup (`fdtget`, metadata only). `opendot-uboot pack` writes `linux` too. Its template named `u-boot` before; whether BL2 reads the property is not known. `Fit::open` does not look at it, so a loader that was installed with `u-boot` is still recognised and can be replaced. New releases must name `linux`; [Updating U-Boot over Wi-Fi](uboot-wifi-ota.md#the-bundle) says where this is checked.

### 3.6 Phase 0 as implemented

Build: `tools/build-bootloader.sh OUT_DIR`. Outputs: `u-boot.bin`, `u-boot-ram-bringup.bin`, `u-boot-phase1-usb.bin` (section 3.7), `u-boot-phase2-ro-ubi.bin` (section 3.8), `u-boot-phase3-ram-linux.bin` (section 3.9), their `.config` files, `u-boot.dtb` and the `.dtb` of the last two, and `SHA256SUMS`. On the USB test unit, `u-boot-phase1-usb.bin` (section 3.7), `u-boot-phase2-ro-ubi.bin` (section 3.8) and `u-boot-phase3-ram-linux.bin` (sections 3.9 and 3.10) have run from RAM, and `u-boot.bin` has started from NAND (sections 3.12 to 3.16), each in the December 2026 build that its section names. Later builds have not run on hardware.
- **CI** (`.github/workflows/bootloader.yml`) runs the script natively on GitHub's `ubuntu-24.04` runner, with `actions/checkout` (v6.1.0) and `actions/upload-artifact` (v7.0.2) pinned to full commit SHAs. `bootloader/u-boot/Containerfile` is the local build environment, on a digest-pinned `ubuntu:24.04` base. Gate 7 builds twice on the same host, so it proves single-host determinism, not that CI and the container give the same bytes.
- **Fixed build identity:** `TZ=UTC`, `LC_ALL=C`, `SOURCE_DATE_EPOCH` from the U-Boot commit, `KBUILD_BUILD_USER=opendot`, `KBUILD_BUILD_HOST=opendot` and an empty `.scmversion`.
- **Optional inputs:** `UBOOT_FRAGMENT=file` is appended to both main builds, followed by `olddefconfig`, and the build fails if any of its lines is missing from `.config`. `UBOOT_TRIAL_PATCH='file ...'` is applied after `patches/`. Both are resolved to absolute paths before the build, so relative paths work from any directory.

Where the implementation departs from sections 3.1–3.4, and why:
- **`src/` holds every new file**, not only drivers: `arch/arm/mach-mediatek/mt8519/`, `include/configs/mt8519.h` and `board/opendot/cannoli/`. The host tests then compile the same `opendot_ab.c` that U-Boot links. `patches/` only changes upstream files.
- **`mtk-snand` is fetched, not committed.** The script fetches `drivers/mtd/mtk-snand/` from `mtk-openwrt/u-boot` at the full commit `99042fe2c08ef835b088e906d07495ab74324ed0` (shallow, blob-filtered) and fails unless `FETCH_HEAD` is that commit. Patches `0003` and `0004` go on top.
- **Both sources come through `tools/fetch-pinned-source.sh`**, pinned by commit and by git tree id (`UBOOT_TREE`, `SNAND_TREE`).
  - **Few requests.** For `mtk-snand` it fetches the commit and trees, then all blobs of the directory in one fetch. A plain `git checkout` after a blob-filtered fetch makes one connection per file, and one hung connection (git waits 5 minutes) failed the whole CI run. The promisor settings are removed afterwards, so git cannot fetch anything later on its own.
  - **Retries.** A dropped or hung connection, a DNS failure, HTTP 408, 429 or 5xx is tried 3 times in all, with 10 s and 20 s between. Each git fetch is cut after 120 s (`mtk-snand`) or 600 s (U-Boot); `OPENDOT_FETCH_TIMEOUT` in seconds overrides both. Any other error, such as a certificate error, a 404 or a wrong commit, fails at once.
  - **Verification on every run**, fetched or reused: the commit object is hashed again, and all checked out files are hashed into a tree that must equal the pinned id.
  - **Reuse.** Verified sources stay in `OUT_DIR/sources/`, one git repository per commit, and the next build into the same `OUT_DIR` needs no network. An entry that does not verify, or came from another URL, is fetched again. It holds only unmodified upstream sources, never a build output or key material; `work/` and the signed outputs are deleted as before. Deleting `OUT_DIR/sources/` is always safe. The check catches damage, not someone who can write to `OUT_DIR`.
  - **TLS.** For an `https` source, redirects to any other protocol are refused and `GIT_SSL_NO_VERIFY` is ignored.
  - `tools/test-fetch-pinned-source.sh` tests this against a local server (`tools/flaky-git-server.py`) that drops, hangs and refuses requests.
- **Standalone DTS** (`dts/mt8519-cannoli.dts`) instead of echo64's three files plus a `-u-boot.dtsi`. echo64's tree references clock, pinctrl and power providers that U-Boot has no drivers for yet. The standalone tree carries the same memory, `reserved-memory`, UART, watchdog, I2C4 and partition data; `DEFAULT_DEVICE_TREE` is `mt8519-cannoli`.
- **The Containerfile is `bootloader/u-boot/Containerfile`.**
- **No `CMD_UBI` and no `CMD_MTD`** in any build, so no `ubi write`, `mtd write` or `mtd erase` command exists. The board code attaches UBI through the UBI core (`ubi_mtd_param_parse("ubi0,2048")`, `ubi_init()`) and reads with `ubi_open_volume_nm(..., UBI_READONLY)` and `ubi_leb_read()`. It refuses to attach when the `ubi0` MTD device is writeable, and detaches unless UBI came up in `ro_mode`.
  - **The `MTD_WRITEABLE` check before `ubi_init()` is what prevents any write during attach:** with no `MTD_WRITEABLE`, UBI's `io_init()` sets `ro_mode` before the scan, so attach can neither scrub, erase nor write. The `ro_mode` check after `ubi_init()`, with a detach when it fails, is a post-condition assertion, made before any volume is read.
  - **Partitions from the DT, with no `mtdparts`.** In `v2026.10`, `mtd_probe_devices()` (`drivers/mtd/mtd_uboot.c`) probes `UCLASS_MTD` and then returns early when `mtdparts`, `mtdids` and their previous values are all unset, which is always the case under `ENV_IS_NOWHERE`. Its fallback to the DT's `fixed-partitions` is never reached, and `ubi0` would not exist. The board code therefore calls `add_mtd_partitions_of()` (`drivers/mtd/mtdpart.c`) itself, for every MTD master that is not a partition and has no partitions yet. That registers the 8 `snand@11018000` partitions from the DT, with `MTD_WRITEABLE` masked by `read-only` on top of the master's `MTD_CAP_ROM`, so `ubi0` is never writeable. Gate 4 checks that the `partitions` node is `fixed-partitions`, which `add_mtd_partitions_of()` requires.
- **The driver's read-only mode (layer 3)**: without `MTK_SPI_NAND_WRITE`, `mtk_snand_do_write_page()` and `mtk_snand_erase_block()` return `-EROFS` before touching the controller, block protection is never unlocked, and the MTD device is registered with `MTD_CAP_ROM` and no `_write`, `_write_oob`, `_erase` or `_block_markbad`. The MTD core then fails every write, erase or mark-bad (`-EROFS` or `-EOPNOTSUPP`) before reaching a driver.
- **No `get_tbclk`/timer code.** The armv8 generic timer already provides it from `CNTFRQ_EL0` (Q8).
- **MMU map.** `mt8519/init.c` replaces `armv8-mem-map.c`. It maps the peripherals at `0x0c000000–0x12000000` as device memory, and DRAM as normal memory except `0x42fc0000–0x43340000` (secure), `0x48000000–0x48100000` (SCP) and `0x50000000–0x50f00000` (ADSP). `board_get_usable_ram_top()` lowers the relocation top below any `reserved-memory` region that reaches into the top 64 MiB.
- **Boot flow in `board_late_init()`** (main build): read `CurrentEL` and `NONRST_REG2`, log both with `WDT_STA` (`0x1000700C`, E2), read Vol+ (only with `DM_I2C`, otherwise "not pressed"), attach UBI, read both `cache` copies, run `od_decide()`, write `NONRST_REG2`, read `boot_<slot>` (all of `used_bytes`; more than `0xD0B000` B is refused) to `loadaddr`, then check the FIT. A failed load goes through `od_load_failed()` and the next slot is tried in the same boot.
  - **Every `NONRST_REG2` write is a fresh masked read-modify-write** at the moment of the write: it reads the register again and changes only bits [3:0], [15:8] and [19:16]. Bits [7:4] and [31:20] keep whatever the hardware holds then, never a value read before the key wait or the UBI attach.
  - **FIT check** (`od_fit_select()` in `fit_boot.c`): `fit_check_format()`; the configuration `default` names (`fit_conf_get_node()`); exactly one `kernel` and one `fdt`, and at most one `ramdisk`, each with at least one `hash` subnode, with the load addresses, sizes and formats of [fit-signatures.md, section 1.1](fit-signatures.md#11-one-configuration-from-e9-to-bootm); no `loadables`; and `fit_image_verify()` passing on every one of them. `fit_all_image_verify()` alone is not enough, because it accepts an image with no `hash` subnode. A failed check is a failed load, so it falls back to the other slot instead of reaching `bootm`.
  - **E9 as revised:** each slot is loaded at most once per boot. A Y chosen by FALLBACK or BOTH_FAILING that fails to load boots X in the same boot (`X2`, reason `fallback-load-failed`); STOP only when both slots have failed in that boot, or X failed and Y is not `BOOTABLE`. On success it sets `bootargs` to `androidboot.slot_suffix=_<slot>` and `bootcmd` to `opendot_boot; reset`, which boots the configuration E9 verified by its name, and `ft_board_setup()` writes the `/chosen` properties of section 5.6. MANUAL and BOTH_FAILING set `bootdelay` to 30 s, as section 5.5 asks of a development build (Phase 0 builds have no production variant yet), then boot the slot `od_decide()` chose. A STOP (nothing loadable) leaves the prompt for 30 s and then resets.
- **`od_decide()` implements E5–E9 of section 5.5:** every `X2`/`Y4`/`X4`/`Y2`/`X3` previous state is an abnormal end, `FAIL_COUNT` saturates at 15, a record needs `max_fail` in 1..7, and `fc ≥ 2 · max_fail` alternates the slots (`OD_ACTION_BOTH_FAILING`). Details the design leaves to the code: equal `seq` prefers LEB 0; `od_decide()` re-checks the record with `od_record_sane()` and treats one that fails as no record.
- **RAM bring-up build** (`fragments/ram-bringup.config`, no `MTK_SPI_NAND`, no `MTD_UBI`) only logs the decision it would take. It writes no register and sets no `bootcmd`.
- **Not in Phase 0:** `dev.config`, `fastboot.config`, Phase 2 clock, pinctrl and I2C drivers, the erased-sector fixup of echo64 patch 0011, `GICV3` init for EL3 diagnostics, and `pack-uboot-fit.sh` (gate 8).

Gates run by the script; any failure stops the build:
1. Host tests of `od_decide()`, the record parser and `od_load_failed()` (including the revised E9 paths): every `OD_STATE` × fail count × reboot mode × key × record (validity, active slot, flags, `max_fail` in and outside 1..7) × foreign register bits, compared with an independent reference model, plus golden bytes with a fixed CRC32 literal (`0x166982F1`, cross-checked with Python's `zlib.crc32`) for the Rust `bootctl` code, every single-bit flip of a record, every `max_fail` byte, `seq` wrap and tie cases, and boot-by-boot crash sequences: fallback at `max_fail`, the `both-failing` alternation, saturation at 15, and crashes after a healthy run counting from 1.
2. ELF entry and `_start` at `0x44e00000`; the first word of `u-boot.bin` is a forward `b` whose target lies past the 64-byte `Image` header and inside `u-boot.bin`; the arm64 `Image` magic is present.
3. `u-boot.bin` ≤ 921,600 B; `__bss_end` < `0x44F40000`; `CONFIG_INIT_SP_RELATIVE=y` and a non-empty hex `CONFIG_SYS_INIT_SP_BSS_OFFSET` in `.config`, or the gate fails; the early stack top `__bss_start + SYS_INIT_SP_BSS_OFFSET` (`0x80000`; the early stack, gd and early malloc sit below it, above `__bss_start`) < `0x47000000`. Measured in the Phase 0 CI build on `ubuntu-24.04`: `u-boot.bin` 336,320 B, `__bss_end` `0x44e4f878`, early stack top `0x44ec8078`; `u-boot-ram-bringup.bin` 242,008 B, early stack top `0x44eb2f18`.
4. `u-boot.dtb` is the tail of `u-boot.bin`. `snand` has `reg-names = "nfi", "ecc"`, and its `partitions` node is `fixed-partitions`. All 8 partitions exist and are `read-only`, and `partition@340000` is `ubi0`. `bootph-all` is on `/soc`, `clk26m` and `uart0`. `/soc` holds exactly the GIC, watchdog, UART0, I2C4 and `snand`. The 12 `reserved-memory` regions of section 4.1 are present and `no-map`.
5. None of these windows intersects a `reserved-memory` region, each is non-empty and inside DRAM: U-Boot before relocation `[0x44e00000, max(__bss_end, early stack top))` (`[0x44e00000, 0x44ec8078)` in the Phase 0 CI build); the relocation window `[0x5C000000, 0x60000000)`, which must hold `SYS_MALLOC_LEN + ENV_SIZE + STACK_SIZE + (__bss_end − 0x44e00000) + 2 MiB`, all read from `.config`; `[CONFIG_SYS_LOAD_ADDR, + 0x7C00000)`; and, with the addresses parsed from `include/configs/mt8519.h`, the kernel `[kernel_addr_r, + 0x2DC0000)`, the FDT `[fdt_addr_r, + 0x800000)` and the initramfs `[ramdisk_addr_r, 0x5C000000)`. Moving any of those addresses into a reserved region fails the gate.
6. No forbidden option in `.config` (section 3.2, plus `CMD_UBI`, `CMD_UBIFS`, `MTD_SPI_NAND`, `MTD_RAW_NAND`). `nm` shows no driver program, erase, unlock or mark-bad symbol, and no UBI or MTD write command, `ubi_leb_write`/`change`/`erase`/`map`/`unmap` or `ubi_create_volume`/`ubi_remove_volume`/`ubi_rename_volumes`. The MTD and UBI core entry points that remain (`mtd_write`, `mtd_erase`, `ubi_io_write` and the like) are listed in the log; on this read-only MTD device they return `-EROFS`.
7. Two clean builds in different directories give a byte-identical `u-boot.bin`.

### 3.7 Phase 1 USB build as implemented

The USB test unit has only GND, D− and D+ wired; it has no 1.8 V UART0. `u-boot-ram-bringup.bin` reports only on UART0, so it is blind there. `u-boot-phase1-usb.bin` reports over USB fastboot `getvar` instead, and through a record in reserved RAM that a RAM-booted Linux reads after a warm reset. It is started the same way: as the kernel of echo64's RAM FIT, through its `Image` header. It has run twice on the USB test unit, from RAM (Runs 1 and 2 below).

**Files.**
- `fragments/phase1-usb.config`: the fragment on top of `opendot_cannoli_defconfig`.
- `dts/mt8519-cannoli-usb.dts`: includes `mt8519-cannoli.dts` and adds five `/soc` nodes, with data from echo64's `mt8519.dtsi`:
  - topckgen (`syscon@10000000`) and infracfg_ao (`syscon@10001000`), as clock providers;
  - scpsys (`syscon@10006000`), with `power-controller` and its `power-domain@7` (SSUSBX);
  - `t-phy@11e00000` (`generic-tphy-v2`, USB2 ports `u2port0` and `u2port1`);
  - `usb@11211000` (`mediatek,mtu3`, `dr_mode = "peripheral"`, `maximum-speed = "high-speed"`, `mediatek,force-vbus`).
- `src/drivers/clk/mediatek/clk-mt8519.c`: a gate-only clock driver for the eight USB clocks of section 2.3. It uses the DT indices of `mt8519-clk.h` and needs neither rates nor parents:
  - topckgen `0x16` and `0x17`: the `ssusb_sys_sel` and `ssusb_xhci_sel` power-down bits 23 and 31, at `0x090`/`0x094`/`0x098`;
  - topckgen `0x6e`, `0x6f` and `0x7a`: inverted;
  - infracfg_ao `0x03`, `0x33` and `0x34`: set/clear.
  It does not use the `clk-mtk.c` framework, which needs a full mux and PLL tree. Phase 2 extends this driver.
- `src/drivers/power/domain/mt8519-power-domain.c`: `mediatek,mt8519-power-controller`, SSUSBX (id 7) only. It implements power-on only, with no `.off`, in the order Linux's `scpsys` uses:
  1. enable the `ssusbx0` clock (topckgen `0x6e`);
  2. set `PWR_ON`, then `PWR_ON_2ND`;
  3. wait for status bit 11 in `0xEEC` and `0xEF0`;
  4. clear `CLK_DIS` and `ISO`, then set `RST_B`;
  5. clear `SRAM_PDN` bit 8 and wait for acknowledge bit 12 to clear;
  6. release INFRA bus protection, step 2 then step 1, through `0x430`, polling `0x428`.

  Each wait times out after 1 s. It does not write `SPM_EN` or any DCM register. Mainline's `mtk-power-domain.c` was rejected because it does both, and it sets an unknown bit in infracfg `0x10`.
- Patch `0005`: when `mediatek,force-vbus` is set, `mtu3_regs_init()` also clears `SSUSB_U2_PORT_OTG_SEL`, as echo64 Linux patch 0001 does. The clear sits in the existing `force_vbus` branch, before `VBUS_FRC_EN | VBUS_ON` are set, the order of Linux's `ssusb_set_force_vbus()`. Mainline's `ssusb_set_force_mode()` only forces `IDDIG`, so the port could otherwise stay under the OTG controller [A].
- Patch `0006`: builds `clk-mt8519.c` under `TARGET_MT8519` and adds `MT8519_POWER_DOMAIN`.
- `src/board/opendot/cannoli/telemetry.c` and `telemetry.h`: originally built only with `USB_FUNCTION_FASTBOOT`; as of section 3.11 the base recorder is linked into all builds while the fastboot diagnostics stay USB-only. `telemetry.c` also adds the `opendot_telem` command that `bootcmd` uses to mark stages `c` and `f`.

**Read-only by construction.**
- The fragment turns off `MTK_SPI_NAND` and `MTD_UBI`, as `ram-bringup.config` does. The board code then only logs the decision it would take. Since Phase 3 PR C it also turns off `DM_I2C` and `SYS_I2C_MTK`, which the defconfig now enables (section 3.10), so the Phase 1 build still links no I2C code; a gate checks it.
- `USB` selects `BLK`, which makes `FASTBOOT_FLASH` visible, so the fragment pins it with `# CONFIG_FASTBOOT_FLASH is not set`. Without it, the `flash` and `erase` commands are absent and `getvar partition-*` does not exist.
- `reboot-bootloader`, `reboot-fastboot` and `reboot-recovery` fail before any write, because there is no flash block device for a BCB.
- `set_active` is a no-op.
- `MMC=y` comes from the Phase 0 defconfig. The DT has no MMC controller.

**Boot flow.**
- `BOOTDELAY=-2` and `AUTOBOOT_KEYED=y` without `AUTOBOOT_KEYED_CTRLC`, with `bootcmd` set to `opendot_telem bootcmd; fastboot usb 0; opendot_telem post-usb; reset`.
- Fastboot runs until the host sends `continue` or `reboot`, or until a `fastboot boot` fails. `fastboot boot` runs `bootm` on the buffer at `0x47000000` (`FASTBOOT_BUF_SIZE` 16 MiB). The AOSP host wraps a FIT in an Android boot image first, so a FIT boots only through the `fastboot_bootcmd` of `phase3-ram-linux` (section 3.9).
- `; reset` turns every way out of fastboot into a warm reset, never a power-off, so the record below survives for the next RAM boot.
- The buffer is echo64's stock-U-Boot fastboot window. Gate 5 checks it against every other OpenDot window, `reserved-memory` and DRAM.
- **No serial abort.** UART0 RX is not wired on the USB test unit and may float [A]. With `BOOTDELAY=2`, any stray byte would stop autoboot and leave U-Boot at a prompt with no USB. The prompt keeps feeding the watchdog (`WATCHDOG_AUTOSTART`), so the unit would sit there silently with trail `il`, which looks like a USB failure. Two settings close that path:
  - `BOOTDELAY=-2` runs `bootcmd` at once and never reads the console for an abort key, so no stop string is needed.
  - `AUTOBOOT_KEYED=y` without `AUTOBOOT_KEYED_CTRLC` makes autoboot run `bootcmd` with Ctrl-C checking off. Without it, a stray `0x03` would end `fastboot usb 0` through `ctrlc()`, and the simple command parser would then skip the rest of `bootcmd`, `reset` included, which again leaves a silent prompt.

**USB identity.**
- VID/PID `0x18d1`/`0x4ee0`: the generic fastboot IDs, which host `fastboot` accepts. MediaTek's `0x0e8d` is avoided because BROM and preloader tools match it.
- `product` is `cannoli`.
- `serialno` (and the USB iSerial) is the constant `opendot-phase1`, never the device's serial.

**`fastboot getvar` variables.** Fastboot answers `getvar X` from the environment variable `fastboot.X` first. `od_telemetry_late()` sets these at the start of `board_late_init()`, which runs before `bootcmd`. The three `opendot-usb-*` variables are read again and rewritten at stages `g` and `f` (below), so `getvar` returns the values read when the gadget bound, after `mtu3` was probed, SSUSBX powered on and the USB clocks enabled:

| Variable | Value |
|---|---|
| `opendot-build` | `phase1-usb <U-Boot version>` |
| `opendot-el` | `CurrentEL` at `board_init()`, decimal |
| `opendot-cntfrq` | `CNTFRQ_EL0` in Hz, decimal (Q8) |
| `opendot-boot` | boot counter carried in the record; 1 when there was no valid record |
| `opendot-dram` | `gd->ram_size` |
| `opendot-relocaddr` | `gd->relocaddr` |
| `opendot-wdt-sta` | `WDT_STA` (`0x1000700C`) |
| `opendot-nonrst-reg` | `NONRST_REG` (`0x10007020`) |
| `opendot-nonrst-reg2` | `NONRST_REG2` (`0x10007024`) |
| `opendot-usb-spm` | SPM `0xEEC`, `0xEF0` and `0xE3C` |
| `opendot-usb-infra` | infracfg_ao `0x090`, `0x0D8` and `0x428` (gate status banks 2 and 6, bus protection) |
| `opendot-usb-top` | topckgen `0x090`, `0x104` and `0x360` |
| `opendot-telemetry` | `0x444f0100` |
| `opendot-prev-trail` | the stage trail of the previous boot's record, or `-` |
| `opendot-bootdelay` | `bootdelay` |
| `product` | `cannoli` |
| `serialno` | `opendot-phase1` |

Register values are `0x%08x`, and a triple is three of them separated by spaces, which stays within fastboot's 60-character response. The built-in `version`, `version-bootloader`, `downloadsize`, `max-download-size` and `current-slot` (always `a`) also answer.

**Telemetry record.**
- **Where:** `0x444f0100`, 1 KiB (`OD_TELEMETRY_ADDR` and `OD_TELEMETRY_SIZE` in `telemetry.h`), inside `minidump` (`0x444f0000`, `no-map`). It is clear of the DTB pointer slot `0x444f0020–0x444f0028` of echo64 patch 0006.
- **Format:** ASCII lines `key value`, zero-padded to 1 KiB:
  - the first line is `opendot-telemetry 1`;
  - then `boot`, `stage`, `trail`, `build`, `el`, `cntfrq`, `dram`, `relocaddr`, `wdt_sta`, `nonrst_reg` and `nonrst_reg2`;
  - from stage `l` on, also `usb_spm`, `usb_infra` and `usb_top`, as last read (stages `l`, `g` and `f`);
  - then `prev_trail`, `prev_stage` (since Phase 2, section 3.8), `prev_wdt_sta`, `prev_nonrst_reg` and `prev_nonrst_reg2` (`-` with no valid previous record);
  - the last line is `crc32 %08x`, the zlib CRC-32 of every byte before that line.
- **Stages:** each one rewrites the record and flushes the data cache to memory. The trail grows by one letter per stage, at most 31 letters (15 before Phase 2); a full trail keeps its newest letters (section 3.8):
  - `i`: `board_init()`;
  - `l`: `board_late_init()`. The USB registers are read before `mtu3` is probed, so they show SSUSBX and the USB clocks as BL2 left them;
  - `c`: `opendot_telem bootcmd`, the first command of `bootcmd`;
  - `g`: `g_dnl_bind_fixup()`, which runs when the fastboot gadget binds. `mtu3` has been probed by then, so SSUSBX is on and the USB clocks are enabled. The USB registers are read again;
  - `f`: `opendot_telem post-usb`, after `fastboot usb 0` returns or fails. The USB registers are read again, so the record keeps their state after the attempt even when `mtu3` never bound;
  - `b`: `board_prep_linux()`, just before `bootm` jumps to Linux.
- **Previous boot:** on the next boot, a record with a valid magic and CRC raises `boot` by one and becomes the `prev_*` fields.
- **Reading it:** from RAM Linux, for example `dd if=/dev/mem bs=256 skip=$((0x444f0100 / 256)) count=4`. This needs `/dev/mem` access to a `no-map` region [A].
- **Interpreting the trail:**
  - `il`: `bootcmd` never ran;
  - `ilc`: U-Boot hung inside `fastboot usb 0` before the gadget bound;
  - `ilcf`: `fastboot usb 0` failed before the gadget bound (`mtu3`, T-PHY or SSUSBX), and `usb_*` hold the registers after the attempt;
  - `ilcg` and no Linux: the gadget bound, but no host talked to it, or the host sent `reboot`, or `fastboot boot` failed. The last two reset from inside fastboot, so they never reach `f`;
  - `ilcgf`: fastboot returned after the host sent `continue`;
  - `ilcgb`: Linux was entered.
- `TOPRGU` registers are only read.

**Bench notes, 2026-12-18 [P].** A read-only observation on a stock Echo Dot 5 with only the three USB pads wired (`GND`, `D−`, `D+`, no 5 V), power-cycled through a smart plug and watched from an Apple Silicon Mac:
- A CDC-ACM port (`/dev/cu.usbmodem*`) appears about 5.06 s after power-on and stays for about 570 ms (±80 ms).
- No USB device is enumerated after stock Fire OS has finished booting.
- On macOS (Darwin 27), `ioreg -p IOUSB` does not list `idVendor` and `idProduct`. `ioreg -p IOService -r -c IOUSBHostDevice -l` does, and gives the VID:PID.

**BL2 after the greeting, 29 and 30 December 2026 [P].** One stock Echo Dot 5 and one Apple Silicon Mac (macOS 27.0.1), watched through `ioreg`, so every start of a window is known only to a few hundredths of a second:
- Without an answer from the computer, the port stayed for 0.76 to 0.80 s, longer than the 570 ms above. The two were watched in different ways, and no reason for the difference was looked for. It reported no USB serial number.
- A page in Chrome sent only the greeting of the download protocol, `A0 0A 50 05`, one byte at a time, and got `5F F5 AF FA`. Then it closed the port and sent no image. This was right in 3 of 3 cold starts, and complete 0.51 to 0.63 s after the port appeared.
- After that BL2 stayed on USB for 98.8, 152.2 and 362.6 s. The port did not come back by itself. All three ended after the page had asked for the power to be cut; the watch sees only that the port is gone, not why.
- **Before, this was open.** From reading BL2, two outcomes looked possible: BL2 waits without a time limit of its own [S], or the watchdog that BL2 arms ends the wait after about 30 to 60 s [A]. The run fits the first. It gives no upper limit, because nobody waited longer than 362.6 s.
- **What follows for a loader:** the greeting has to fit into the window. The image probably does not, but no image was sent after a pause. An Echo that was greeted and then left alone does not start by itself in this time; it needs a power cut.
- **Not shown:** whether BL2 still takes an image after such a pause, whether the first byte of the greeting is already enough to hold it, and any other Echo.

**Run 1, 2026-12-18 [P].** `u-boot-phase1-usb.bin` from commit `434fbf4`, started from RAM on the USB test unit and watched from the Apple Silicon Mac of the bench notes:
- Clean mainline U-Boot `v2026.10` booted from RAM on the first attempt.
- About 1.8 s after start, macOS enumerated the gadget at High Speed as `18d1:4ee0`, manufacturer `U-Boot`, product `USB download gadget`, serial `opendot-phase1`, `bDeviceClass` 0, `bcdDevice` `0x7eaa`.
- The gadget stayed attached, and U-Boot kept feeding the watchdog for more than 80 s, with no crash and no watchdog reset.
- macOS left the `IOUSBHostDevice` in `!registered, !matched`, with no configuration set and no interfaces. `fastboot devices` stayed empty, and `fastboot -s opendot-phase1 getvar product` stayed at `< waiting for any device >`.

**Run 1 analysis.** The U-Boot side of enumeration was traced in `v2026.10` [S]:
- Every descriptor macOS read is valid and comes over PIO on ep0. `mtu3_ep0_isr()` and `ep0_tx_state()` (`drivers/usb/mtu3/mtu3_gadget_ep0.c:716-797`, `584-622`) send each reply in one packet, and the device, configuration, qualifier and string descriptors are all at most 64 bytes:
  - `composite_setup()` (`drivers/usb/gadget/composite.c:1044-1082`) returns the device descriptor with `bcdUSB` `0x0200` and `bMaxPacketSize0` 64, set in `mtu3_link_isr()` (`mtu3_core.c:628`, `674`);
  - the High Speed configuration is 32 bytes: the configuration (`bmAttributes` `0xc0`, self-powered, from `g_dnl.c:149`; `bMaxPower` 1 from `USB_GADGET_VBUS_DRAW` 2, `composite.c:214`), one interface `ff/42/03` and bulk `0x81`/`0x01` with `wMaxPacketSize` 512 (`f_fastboot.c:91-130`). It is chosen because `maximum-speed = "high-speed"` keeps `gadget_is_superspeed()` false while `USB_MTU3` selects `USB_GADGET_DUALSPEED` (`composite.c:258-267`);
  - the qualifier and other-speed configuration are valid. A BOS request at High Speed is stalled (`composite.c:1083-1094`), and macOS does not ask for BOS when `bcdUSB` is `0x0200`.
- `bcdDevice` `0x7eaa` is `(2026 << 4) | 10`, `U_BOOT_VERSION_NUM` and `U_BOOT_VERSION_NUM_PATCH` (`g_dnl.c:253-256`). That is the expected value, not a fault.
- Bulk endpoints, QMU and DMA are only used from `SET_CONFIGURATION` on: `set_config()` (`composite.c:367-466`), then `fastboot_set_alt()` (`f_fastboot.c:316-366`), `mtu3_ep_enable()` (`mtu3_gadget.c:57-121`) and `mtu3_config_ep()` (`mtu3_core.c:343-442`). Cache maintenance for the GPDs and buffers is in `mtu3_prepare_*_gpd()` (`mtu3_qmu.c:182-249`) and `dma_map_single()`. A failure there would stall `SET_CONFIGURATION`. A registered device would then fail configuration in a matched driver, rather than staying `!registered, !matched`.
- `!registered, !matched` means macOS never registered the device for driver matching. A configuration is only set after matching, so the host never sent `SET_CONFIGURATION`, and nothing beyond ep0 was used.
- No defect was found in `mtu3`, `g_dnl`, `composite` or `f_fastboot` that explains the run. No patch was added.
- Leading explanation [A]: macOS gated the accessory. On Apple silicon laptops, macOS asks before a new USB accessory may connect, and it does not use the accessory until it is allowed; a locked Mac must be unlocked first ([Apple](https://support.apple.com/102282)). The gadget's VID, PID and serial were new to this Mac, while the stock CDC-ACM port of the bench notes connected on the same Mac. Apple does not document the `ioreg` state of a gated accessory, so this is unconfirmed.

**Run 2 checks** (same binary, no rebuild):
- Before the run: unlock the Mac, keep the screen on, and watch for the accessory prompt. Choose Allow. Alternatively, set System Settings → Privacy & Security → Allow accessories to connect to "Automatically when unlocked" for the run.
- Record `ioreg -p IOService -r -c IOUSBHostDevice -l` before and after Allow. Pass: `registered, matched`, an `IOUSBHostInterface` of class `ff/42/03` appears, `fastboot devices` lists `opendot-phase1`, and every `getvar` in the table above answers.
- If the device stays `!registered` with no prompt, a USB analyser or macOS `IOUSBHostFamily` log of the control transfers after the strings is the next step, because the telemetry record has no stage for `SET_CONFIGURATION`.

**Run 2, 2026-12-18 [P].** The same `u-boot-phase1-usb.bin` (commit `434fbf4`, 306,864 B), on the USB test unit and the Mac of Run 1, with "Allow accessories to connect" set before the run. RAM only: no NAND or other flash write.
- **Cold boot.** About 4 s after the smart plug powered the unit on, BL2's CDC-ACM port answered. Handshake, upload, checksum and jump all succeeded on the first attempt.
- **Enumeration.** macOS registered the gadget this time:
  - `18d1:4ee0`, `USB download gadget`, serial `opendot-phase1`;
  - device `registered, matched, active`, High Speed (`Device Speed` 2, 480 Mb/s link), `kUSBCurrentConfiguration` 1;
  - interface `Android Fastboot@0`, class `ff/42/03`, `registered, matched`.

  `fastboot devices` listed `opendot-phase1` on the first try, about 6 s after the jump. This confirms the leading explanation of Run 1: macOS had gated the new accessory. No U-Boot change was needed.
- **Warm reset.** `fastboot reboot` answered `OKAY` and reset the SoC. About 6 s later BL2's USB window was back, the same binary was loaded again the same way, and fastboot re-enumerated about 7 s after the jump.

Every `getvar` of the table above answered. The warm column was read after `fastboot reboot`; "same" means an identical value, and "—" means not queried:

| Variable | Cold boot | Warm boot |
|---|---|---|
| `product` | `cannoli` | — |
| `serialno` | `opendot-phase1` | — |
| `version-bootloader` | `U-Boot 2026.10` | — |
| `max-download-size` | `0x01000000` | — |
| `opendot-build` | `phase1-usb 2026.10` | — |
| `opendot-el` | `3` | same |
| `opendot-cntfrq` | `13000000` | same |
| `opendot-boot` | `1` | **`2`** |
| `opendot-dram` | `0x20000000` | same |
| `opendot-relocaddr` | `0x5ff98000` | same |
| `opendot-wdt-sta` | `0x00000000` | same |
| `opendot-nonrst-reg` | `0x00000000` | same |
| `opendot-nonrst-reg2` | `0x00000003` | same |
| `opendot-usb-spm` | `0x001ff807 0x001ff807 0x0000000d` | same |
| `opendot-usb-infra` | `0x00000000 0x00000000 0xffff0000` | same |
| `opendot-usb-top` | `0x03030101 0x00f13f30 0x00000001` | same |
| `opendot-telemetry` | `0x444f0100` | same |
| `opendot-prev-trail` | `-` | **`ilcg`** |
| `opendot-bootdelay` | `-2` | — |

What the values show:
- **`CurrentEL` 3.** BL2's USB download path jumps to the payload without passing through TF-A BL31 (Q8, section 4.3).
- **`CNTFRQ` 13 MHz is U-Boot's own value.** At the highest EL, `start.S` writes `CONFIG_COUNTER_FREQUENCY` (13000000 in the defconfig) into `CNTFRQ_EL0` before `board_init()` (`arch/arm/cpu/armv8/start.S:141-145` at `v2026.10`) [S]. What BL2 leaves in it is not measured.
- **DRAM and relocation.** `0x20000000` is 512 MiB, as in section 4.1. `relocaddr` `0x5ff98000` lies in the relocation window `[0x5C000000, 0x60000000)` of section 4.2, cold and warm. `malloc` and `sp` are not reported.
- **The record survives U-Boot's reset.** `boot` went from 1 to 2, so the record at `0x444f0100` kept a valid magic and CRC. Its trail, `ilcg`, is `board_init`, `board_late_init`, `bootcmd` and gadget bind; there is no `f` or `b`, because the host's `reboot` reset from inside fastboot (trail list above).
- **TOPRGU baseline (Q7).** `NONRST_REG` is 0 and `NONRST_REG2` is `0x3` after both the cold and the warm boot: bits [1:0] set, bits [31:2] clear, so `OD_STATE` [15:8] and `FAIL_COUNT` [19:16] read 0. In section 5.4, 3 in bits [3:0] is BL2's "bootloader" reboot mode. Both boots came through BL2's USB download path, so it is unknown whether BL2 writes 3 on every boot or only on this path [A]. The value after a NAND boot must be read before U-Boot acts on bits [3:0]. `WDT_STA` is 0 after `fastboot reboot`: either U-Boot's reset path does not latch a status bit, or BL2 clears it before the jump [A]. Which bits survive which reset is still unmeasured.
- **USB register baseline.** The three triples are identical cold and warm. They are read at stage `g`, with SSUSBX on and the USB clocks enabled, so they are the known-good reference for the Phase 2 clock and power-domain work:
  - SPM `0xEEC`, `0xEF0`, `0xE3C`: `0x001ff807 0x001ff807 0x0000000d`;
  - infracfg_ao `0x090`, `0x0D8`, `0x428`: `0x00000000 0x00000000 0xffff0000`;
  - topckgen `0x090`, `0x104`, `0x360`: `0x03030101 0x00f13f30 0x00000001`.
- **`getvar all` is not a substitute for explicit queries.** It lists only U-Boot's generic variables (`version` `0.4`, `downloadsize` `0x01000000`, `current-slot` `a`, `is-userspace` `no`, `product` `Board not set`, `platform` `platform not set`) and none of the `opendot-*` ones. An explicit `getvar product` returns `cannoli`, and every explicit `opendot-*` query answers. Bench scripts query each variable by name.

**Assumptions [A], to settle on hardware:**
- BL2 leaves the USB PLL and `univpll` running, because the clock driver only ungates. **[P], Run 2:** with only ungating, the gadget ran at High Speed and answered bulk `getvar` traffic.
- `minidump` RAM keeps its contents across a watchdog (`SWRST`) warm reset, the same assumption as pstore in section 7.2. **[P], Run 2, for U-Boot's own reset (`fastboot reboot`)**, and **[P], Phase 2 Run 1, for a genuine watchdog timeout** (section 3.8).
- The OTG_SEL clear matches echo64's Linux behaviour.

**Gates added to section 3.6** (all in `tools/build-bootloader.sh`, all on the Phase 1 USB build):
- every gate the other builds pass, with `/soc` extended by the five USB nodes;
- the USB DT gate: `mediatek,mtu3`, `reg-names`, `dr_mode`, `maximum-speed`, `mediatek,force-vbus`, `power-domains`, `generic-tphy-v2`, the power controller and `power-domain@7`;
- the configuration gate:
  - `# CONFIG_FASTBOOT_FLASH is not set` must be present;
  - `FASTBOOT_FLASH`, `FASTBOOT_OEM_RUN`, `FASTBOOT_UUU_SUPPORT`, `MTK_SPI_NAND` and `MTD_UBI` must not be `y`;
  - `USB_FUNCTION_FASTBOOT`, `CMD_FASTBOOT`, `USB_MTU3_GADGET`, `PHY_MTK_TPHY` and `MT8519_POWER_DOMAIN` must be `y`;
  - `nm` must show no `mtk_snand_`, `ubi_`, `bcb_store` or fastboot storage back-end symbol;
  - the record magic must be in `u-boot.bin`;
- the telemetry gate: the record lies inside `minidump`, read from the DTB, and outside the DTB pointer slot;
- gate 5 with the fastboot buffer as an extra window;
- size ≤ 921,600 B;
- `SHA256SUMS` lists `u-boot-phase1-usb.bin` and its `.config`.

### 3.8 Phase 2 USB diagnostic build (`phase2-ro-ubi`)

`u-boot-phase2-ro-ubi.bin` is the Phase 1 USB build plus read-only SPI-NAND, read-only UBI, I2C4 and the scratch-register and watchdog tests of Q6, Q7 and Q10. Every one of them runs only when the host asks for it over fastboot. It is started the same way as Phase 1, as the kernel of echo64's RAM FIT. Runs 1 and 2 are recorded at the end of this section.

**Files.**
- `fragments/phase2-ro-ubi.config`: the Phase 1 USB lines, plus `MTK_SPI_NAND`, `MTD_UBI` (no fastmap, no `CMD_UBI`), `SHA256`, `DM_I2C`, `SYS_I2C_MTK` (no `CMD_I2C`), `FASTBOOT_OEM_BOARD` and `CONSOLE_RECORD` (no `CONSOLE_RECORD_INIT_F`).
- `dts/mt8519-cannoli-phase2.dts`: includes `mt8519-cannoli-usb.dts`. The fixed 124.8 MHz clock `oscillator-i2c-pwr` (`univpll3_d4`, the `i2c_pwr_sel` stand-in) and the `i2c4` clocks `main` (that stand-in) and `dma` (`clk26m`, whose rate U-Boot never reads) and `clock-frequency = <100000>` were added here first; since Phase 3 PR C they are in `mt8519-cannoli.dts`, so every build has them (section 3.10).
- `src/board/opendot/cannoli/diag.c`: the lazy probes and the fastboot handlers. The board `Makefile` builds it, and defines `OD_DIAG`, only when `USB_FUNCTION_FASTBOOT`, `FASTBOOT_OEM_BOARD`, `MTD_UBI`, `DM_I2C`, `SHA256`, `CONSOLE_RECORD`, `WDT` and `CYCLIC` are all `y`; otherwise upstream's weak `fastboot_oem_board()` stays and the build still links. `opendot_diag.c`/`.h`: the parsers, the trail helper and the response formatters, built into both USB builds (since Phase 3 PR C into every build, for the I2C4 rate) and for the host, and tested by `tests/test_opendot_diag.c`. `cannoli.h`: what `cannoli.c` and `diag.c` share, including, since Phase 3 PR C, the I2C4 clock guard and its register addresses, which moved from `diag.c` to `cannoli.c` (section 3.10).
- Patch `0007`: a weak `fastboot_board_getvar()` that `fastboot_getvar()` calls for a variable it does not know. Upstream has a board hook for `oem` (`FASTBOOT_OEM_BOARD`) but none for `getvar`.
- Patch `0008`: `mediatek,mt8519-i2c` in `mtk_i2c.c` with the data of section 2.1, checked against echo64's Linux patch 0004 in section 2.3.
- Patch `0011` (Phase 3 PR C, section 3.10): `mtk_i2c_transfer()` refuses a message with `len == 0`.
- Patch `0009`: `MT29F4G01ABBFD` (`2c 35`) in `mtk-snand-ids.c` (section 2.2). It is in every build, because every build applies all patches; the main and `phase2-ro-ubi` builds, which enable `MTK_SPI_NAND`, are gated on the model name in `u-boot.bin`.

**Lazy probing.** USB fastboot must come up even if a new driver hangs:
- In every build with `USB_FUNCTION_FASTBOOT`, `board_late_init()` reads neither Vol+ nor NAND, attaches no UBI, writes no `NONRST_REG2` and loads no slot; it only logs the decision. `bootcmd`, `BOOTDELAY=-2`, `AUTOBOOT_KEYED` without Ctrl-C and the trail `i`/`l`/`c`/`g`/`f` are those of Phase 1.
- Each hardware step writes a telemetry stage before and after it (below). A hang leaves its stage in the record; the watchdog (15 s, fed only by U-Boot's loop) resets the SoC, and `opendot-prev-trail` and `opendot-prev-stage` of the next boot show where it stopped.
- Results are cached for the boot. The NAND probe is retried only by `oem board:nand-probe`; the UBI attach is tried at most once per boot.
- **Clock guards** [S], every bit from section 2.3. Before the first NFI access, infracfg_ao `0x0D8` bits 1, 2, 3 and 16 (NFI, ECC, NFI hclk, SNFI pad) must read clear, and so must the power-down bits 7 (`nfi1x_sel`) and 15 (`spinfi_bclk_sel`) of topckgen `0x0B0`. Before the first I2C4 access, in this order:
  1. topckgen `0x0D0` bit 7 (`i2c_pwr_sel` power-down) and infracfg_ao `0x0AC` bit 5 (`infra_ao_i2c_pwr_bclk`) read clear;
  2. infracfg_ao `0x094` bit 18 (`infra_ao_ap_dma`) reads clear;
  3. `0x11009E00` bit 1 (the `imp_iic_wrap_peri` I2C4 gate) reads clear, read between stages `k` and `K`;
  4. the rate of `i2c_pwr_sel`, computed by `od_i2c_pwr_hz()` from `0x0D0` [2:0] and `univpll` `CON1` (`0x1000C20C`, read between stages `p` and `P`), equals the 124.8 MHz of the DT stand-in. Mux values 0 to 3 are computed; 4 (`syspll2_d8`, which would need `mainpll`) and the reserved values give 0 and fail.

  Otherwise the request fails with `err=clk -5` and the controller is never touched, because an access to a gated block can stall the bus, and a wrong source rate would give a wrong SCL rate. No clock, gate or pinmux register is written. `od_mtk_pll_hz()` and `od_i2c_pwr_hz()` are in `opendot_diag.c` and covered by the host test.
- **Hardware [P], Runs 1 and 2 (below).** `0x0B0` read `0x02030402`: `nfi1x_sel` 2 (`syspll4_d2`), `spinfi_bclk_sel` 4 (`syspll4_d2`), `ecc_sel` 3 (`univpll_d6`) and `gcpu_sel` 2 (`univpll1_d2`), no power-down bit set. `0x0D0` read 3: `i2c_pwr_sel` on `univpll3_d4`, so the 26 MHz-only guard of Run 1 refused I2C4 with `err=clk -5`. Run 2 read `univpll` `CON1` `0x00180000` and the same `0x0D0` and gate values, so `univpll3_d4` is 124.8 MHz [P] (section 2.3) and the guard passed.

**Read-only by construction.**
- Configuration: `MTK_SPI_NAND_WRITE` off (no program, erase or mark-bad path, `MTD_CAP_ROM`), all 8 partitions `read-only` (the DTB gate: gate 3 of section 3.4, run as gate 4 of section 3.6), `FASTBOOT_FLASH` off, no `CMD_UBI`, `CMD_MTD`, `CMD_NAND` or `oem run`/`format`/`console`, UBI fastmap off.
- Runtime guard: `od_mtd_probe()` fails with `-EPERM` when any MTD device or partition has `MTD_WRITEABLE`, before UBI is attached; after the attach, `ubi_devices[0]->ro_mode` must be 1 or UBI is detached again (`ubi_exit()`). The main build uses the same helpers.
- UBI itself: `io_init()` sets `ro_mode` when the MTD device lacks `MTD_WRITEABLE` (`drivers/mtd/ubi/build.c:784` at `v2026.10`), besides the EC/VID check of section 1.1. In `ro_mode`, `ubi_io_write()` and `ubi_io_sync_erase()` return `-EROFS` and `ubi_do_worker()` runs no queued work (`wl.c:533`), so there is no scrub, wear-levelling move or erase. No Kconfig or source change was needed.
- The only writes are:
  - `NONRST_REG` and `NONRST_REG2` [31:16] (`oem board:nonrst-set`);
  - the TOPRGU mode and length (`oem board:wdt-timeout`);
  - the I2C4 controller registers and its AP_DMA channel at `0x11000480` (a reset, then the addresses and lengths of each transfer), from the `mtk_i2c` probe and transfers;
  - the NFI and ECC controller registers, from `mtk-snand`: SNFI mode, MAC and NFI resets, page format, ECC setup, and the command, address and DMA registers of each read;
  - the SPI-NAND chip itself, during the `mtk-snand` probe: the reset command (`0xFF`) and, on every die, `SET FEATURE` writes to the configuration register (`0xB0`) that clear the on-die ECC enable and set or clear quad enable, each only when the bit differs. With `MTK_SPI_NAND_WRITE` off, the protection register (`0xA0`) is not written (patch `0004`). On the Micron part, the bit `mtk-snand` calls quad enable is Continuous Read (section 2.2); since patch `0012` it is cleared, not set. **[A]:** that these feature bits are volatile, so that the next reset gives BL2 and Linux the part as they left it, is to check against the `MT29F4G01ABBFD` datasheet (Q6 named the part in Run 1); Linux's `micron_spinand_init()` clears Continuous Read on every probe either way;
  - the telemetry record.

**Response length.** `FASTBOOT_RESPONSE_LEN` is 65 and `fastboot_response()` formats into the 60 bytes after the 4-byte tag, NUL included (`drivers/fastboot/fb_common.c:42-54`), so an `OKAY` or `FAIL` payload holds **at most 59 characters**. Every response comes from a formatter in `opendot_diag.c`, and the host test checks the worst cases.

**`fastboot oem board:<command>`** (upstream `FASTBOOT_OEM_BOARD`). AOSP `fastboot` may not print the payload of an `oem` `OKAY`, so each result is also kept in `getvar opendot-oem`:

| Command | Action | Response |
|---|---|---|
| `nand-probe` | probe `mtk-snand` and the OF partitions, check every MTD for `MTD_WRITEABLE`; retries after a failure | as `opendot-nand-id`, or `rc=<errno>` |
| `ubi-attach` | attach `ubi0` read-only (probes first) | as `opendot-ubi-info` |
| `nonrst-set <reg> <hi16>` | write `NONRST_REG` (`0x10007020`); read-modify-write `NONRST_REG2` (`0x10007024`), replacing [31:16] and keeping [15:0]; stage `s` | both registers read back, `0x%08x 0x%08x` |
| `wdt-timeout` | answer `OKAY`, let the fastboot loop deliver it for 200 ms, then stage `w`, `wdt_start()` with 1000 ms, and spin without `schedule()`: a genuine TOPRGU timeout, not `SWRST`. If no watchdog starts, stage `W` and `opendot-oem` becomes `err=wdt-start <errno>` | `wdt reset 1000 ms after 200 ms` |

`nand-probe`, `ubi-attach` and `wdt-timeout` take no argument; any argument fails with `err=usage -22`. The command parser is `od_oem_token()` in `opendot_diag.c`, covered by the host test.

The `reboot` path was the model: `rx_handler_command()` queues `OKAY` and only resets from the IN completion (`compl_do_reset`, `drivers/usb/gadget/f_fastboot.c:422-426`, `569-575`). A board OEM command cannot set that completion, so `wdt-timeout` arms a cyclic function instead and lets the gadget loop run for 200 ms first.

**`fastboot getvar`** (patch `0007`), alongside every Phase 1 variable:

| Variable | Value | Touches |
|---|---|---|
| `opendot-nand-clk` | infracfg_ao `0x0D8`, topckgen `0x0B0` (raw, for the clock guards above) | registers only |
| `opendot-nand-id` | the driver's line, from the recorded console (Q6): `SPI-NAND: <model> (<n>MB)` or `SPI-NAND: Unrecognized SPI-NAND ID: xx xx xx xx` (chip messages carry no category after `SPI-NAND: `; NFI, SNFI and ECC ones add `NFI: `, `SNFI: ` or `ECC: `). Those two are preferred over the driver's warnings, such as `SPI-NAND: Failed to disable On-Die ECC engine`; without either, the last `SPI-NAND: ` line | probes NAND |
| `opendot-nand-geom` | `sz=0x… eb=0x… pg=0x… oob=… parts=… ro=1` | probes NAND |
| `opendot-ubi-info` | `ro=… vols=… pebs=… bad=… leb=… minio=…` | attaches UBI |
| `opendot-ubi-vol:<id or name>` | `<id> <name> <S or D> <used bytes> <reserved bytes> <reserved PEBs>`, then ` corrupt` if UBI marked it; a long name is cut to fit | attaches UBI |
| `opendot-ubi-sha1:<vol>`, `opendot-ubi-sha2:<vol>` | the first and the second 32 hex digits of the SHA-256 of the volume's `used_bytes` (for a dynamic volume all reserved LEBs, unmapped ones reading `0xFF`). Streamed one LEB at a time through one LEB-sized buffer; the digest of the last volume is cached, so `sha2` does not read NAND again | reads the volume |
| `opendot-ubi-readlen` | `len=… lebs=… err=… first=… rc=…` of the last SHA read; reading continues past a bad LEB to count errors, and the SHA then fails | — |
| `opendot-ubi-fit:<vol>` | `size=<totalsize> arb=<anti-rollback-version or -> ts=<timestamp or -> images=<n>` | reads the FIT into the `loadaddr` window |
| `opendot-ubi-fitdesc:<vol>` | the root `description`, cut to 59 characters, non-printable characters as `?` | cached FIT |
| `opendot-ubi-fitimgs:<vol>` | the `/images` node names, comma-separated, ` +<n>` for names that did not fit | cached FIT |
| `opendot-i2c4-clk` | topckgen `0x0D0`, infracfg_ao `0x0AC` and `0x094`, then `0x11009E00` (Q10), or `gated` in its place when `0x0D0` bit 7 or `0x0AC` bit 5 is set, then `univpll` `CON1` (`0x1000C20C`); `0x11009E00` is read between stages `k` and `K`, `CON1` between `p` and `P` | registers only |
| `opendot-i2c4-scan` | the 7-bit addresses from `0x08` to `0x77` that acknowledge a zero-length write (address only, no data byte), or `none`. With patch `0011` every zero-length message fails with `-EOPNOTSUPP` before the controller is started, so the scan answers `none` | probes I2C4 |
| `opendot-volplus` | `reg=0x.. volup=<0 or 1> voldown=<0 or 1>` from the CPLD (`0x08`, register `0xF0`, active-low) | probes I2C4 |
| `opendot-nonrst-now` | `WDT_STA`, `NONRST_REG` and `NONRST_REG2` as they read now | registers only |
| `opendot-log`, `opendot-log:<n>` | `op=<step> lines=<n> dropped=<n> ovf=<0 or 1>`, or line `n` of the console output of the last NAND probe or UBI attach. `CONSOLE_RECORD` is on only during those steps. `ovf=1`: the 16 KiB record buffer filled, so the lines are the first ones and the rest were not recorded | — |
| `opendot-oem` | the last `oem board:` response | — |

- No raw volume data leaves the device: only FIT metadata, image names and SHA-256 digests. A volume that is not a FIT, such as `idme_nand`, answers `err=nofit` without its first bytes.
- `getvar all` still lists only U-Boot's generic variables (section 3.7); query each one by name.

**Telemetry.** New stages: `n`/`N` (NAND probe start and end), `u`/`U` (UBI attach), `r`/`R` (a SHA or FIT read, from just before the volume is opened, since opening a static volume the first time reads and checks all its LEBs), `x`/`X` (I2C4 bus probe), `y`/`Y` (the I2C4 address scan, or the CPLD register read of `opendot-volplus`), `k`/`K` (the read of `0x11009E00`), `p`/`P` (the read of `univpll` `CON1`), `s` (`nonrst-set`), `w` (`wdt-timeout`), `W` (the watchdog did not start). The stage name says how each step ended, for example `nand-failed`. In both USB builds:
- the trail holds 31 letters. When it is full, the oldest letters go: the trail becomes `+` and the newest 30 letters, so a long bench session still ends in its last marks;
- the record also keeps `prev_stage`, the `stage` of the previous boot's record, and `fastboot getvar opendot-prev-stage` answers it (`-` with no valid previous record). After a hang, it names the step that never finished even when the trail had rolled.

**I2C4.** Mainline `mtk_i2c` with patch `0008`. The driver needs a `main` and a `dma` clock handle; the DT points them at fixed clocks, so the clock framework writes nothing. `main` is the 124.8 MHz `univpll3_d4` stand-in, used only after the guard above has computed the same rate from the hardware; `mtk_i2c` divides it by 4 to 31.2 MHz; `mtk_i2c_calculate_speed()` needs `opt_div` = 15.6 MHz / 100 kHz = 156 = 3 × 52, so it picks sample count 3 and step count 52 (register values 2 and 51) and reaches 100 kHz exactly. Run 1 had pointed `main` at the 26 MHz `clk26m` and refused the bus. The real I2C clocks stay for the Phase 3 clock driver. The pinmux of pins 4 and 5 is not read, because the GPIO base is not verified yet [A]. In Run 2, `opendot-i2c4-scan` reset the SoC; the cause is a zero-length probe that makes `mtk_i2c` clean the cache line at address 0, which U-Boot does not map on MT8519 (Run 2, below). Patch `0011` (section 3.10) now refuses that message.

**Identity.** `opendot-build` is `phase2-ro-ubi <U-Boot version>`, `serialno` is `opendot-phase2`, `product` is `cannoli`, VID/PID `18d1:4ee0`.

**Gates** (all in `tools/build-bootloader.sh`):
- every gate the Phase 1 USB build passes (entry, size, DT with the five USB nodes and the 8 read-only partitions, memory, read-only, USB DT, telemetry);
- `FASTBOOT_FLASH`, `FASTBOOT_OEM_RUN`, `FASTBOOT_UUU_SUPPORT`, `FASTBOOT_CMD_OEM_FORMAT`/`PARTCONF`/`BOOTBUS`/`CONSOLE`, `CONSOLE_RECORD_INIT_F`, `CMD_I2C` and `AUTOBOOT_KEYED_CTRLC` are not `y`; `# CONFIG_FASTBOOT_FLASH is not set`, `BOOTDELAY=-2` and `AUTOBOOT_KEYED=y` are present; the fastboot, USB, `FASTBOOT_OEM_BOARD`, `MTK_SPI_NAND`, `MTD_UBI`, `SHA256`, `DM_I2C`, `SYS_I2C_MTK` and `CONSOLE_RECORD` options are `y`;
- no fastboot storage back-end symbol; the Phase 2 identity and handler names are in `u-boot.bin`, the Phase 1 identity is not (and the Phase 1 build carries no Phase 2 identity);
- `i2c@11008000` is `mediatek,mt8519-i2c` with clocks `main dma`, alias `i2c4` points at it, its `main` clock is `/oscillator-i2c-pwr` (`univpll3_d4`), and that clock's rate is the `OD_I2C4_SRC_HZ` of `cannoli.h` (of `diag.c` before Phase 3 PR C), which the gate reads from the copied source;
- the main and `phase2-ro-ubi` `u-boot.bin` contain `MT29F4G01ABBFD` (patch `0009`);
- `SHA256SUMS` lists `u-boot-phase2-ro-ubi.bin`, its `.dtb` and its `.config`.

**Bench order** (RAM only, USB test unit). Every step that can reset the SoC runs with the USB loader armed first, so that BL2's USB download window catches the warm reset and starts this RAM U-Boot again with `opendot-prev-trail` and `opendot-prev-stage` intact. The `0xB0` writes of the NAND probe are volatile only by assumption [A], so no warm reset follows a `nand-probe` in the same boot:
1. `getvar opendot-build`, `opendot-nand-clk`, `opendot-i2c4-clk`.
2. Q7, in a boot that never probes NAND: `oem board:nonrst-set <pattern> <hi16>`, `getvar opendot-nonrst-now`, then `fastboot reboot` and, after the RAM boot, `opendot-nonrst-reg`/`reg2`, `opendot-prev-trail` and `opendot-prev-stage`; repeat with `oem board:wdt-timeout` (expect `prev-trail` ending in `w` and `prev-stage` `wdt-timeout`; `WDT_STA` is no criterion, it read 0 even after a genuine watchdog timeout in Run 1) and with a power cycle.
3. Q10, still before any NAND step: `opendot-i2c4-scan`, then `opendot-volplus` with Vol+ released and held.
4. Restore: `oem board:nonrst-set 0 0`, which writes `NONRST_REG` 0 and clears `NONRST_REG2` [31:16] while keeping [15:0], the Run 2 baseline (section 3.7). Check with `getvar opendot-nonrst-now`: `NONRST_REG` `0x00000000` and `NONRST_REG2` `0x0000xxxx`, where `xxxx` is what [15:0] held.
5. `oem board:nand-probe`, then `getvar opendot-oem`, `opendot-nand-id`, `opendot-nand-geom`, `opendot-log` and each `opendot-log:<n>` (Q6).
6. `oem board:ubi-attach`, `getvar opendot-ubi-info`, `opendot-ubi-vol:0` up to the volume count; compare with section 1.1.
7. `opendot-ubi-sha1`/`sha2` and `opendot-ubi-readlen` for `uboot_a/b`, `tee1`, `boot_a/b`, `idme_nand`, `misc` and `cache`, compared with read-only Linux (gate 2 of section 7.2).
8. `opendot-ubi-fit`, `fitdesc` and `fitimgs` for `uboot_a/b`, `tee1/2` and `boot_a/b`.
9. A full power cut ends every boot that ran `nand-probe`: no `fastboot reboot`, no `wdt-timeout` and no return to stock firmware before it.

**Assumptions [A], to settle on hardware:** the `0xB0` feature bits are volatile (section 2.2); the host `fastboot` waits long enough for a SHA of a large volume (`system_a` is 508 LEBs, about 125 MiB; Run 2 hashed the 53-LEB `boot_a` within about a second), so start with the small ones. Run 2 settled the others [P]: BL2 leaves the NAND pinmux on, MT7986's `latch_lat` 0 and `sample_delay` 40 read the part (Q6), the part reads correctly with Continuous Read on, and `univpll` runs at 2496 MHz (section 2.3); its Q10 follow-up showed that BL2 leaves the I2C4 pinmux usable and that `mtk_i2c` with `regs_v3` and DMA works on MT8519.

**Run 1, 2026-12-18 [P].** `u-boot-phase2-ro-ubi.bin` from commit `aa39d71` (414,128 B; 417,792 B as the BL2 download image), on the USB test unit and the Mac of section 3.7. Four RAM loads through BL2's USB download path (one cold power-on, one `fastboot reboot`, one watchdog timeout, one cold power-on after a 10 s power cut), each with the fastboot device up, no hang, and no NAND or other flash write.

- **Baseline** (cold power-on): `product` `cannoli`, `serialno` `opendot-phase2`, `version-bootloader` `U-Boot 2026.10`, `opendot-build` `phase2-ro-ubi 2026.10`, `opendot-el` 3, `opendot-cntfrq` 13000000, `opendot-boot` 1, `opendot-dram` `0x20000000`, `opendot-relocaddr` `0x5ff7e000` (inside `[0x5C000000, 0x60000000)`; the larger image relocates lower than Phase 1's `0x5ff98000`), `opendot-bootdelay` -2, `opendot-wdt-sta` 0, `opendot-nonrst-reg` 0, `opendot-nonrst-reg2` `0x00000003`, `opendot-prev-trail` and `opendot-prev-stage` `-`.
- **Clocks.** `opendot-nand-clk` `0x00000000 0x02030402`: the four NAND gates on and no topckgen power-down bit set, so the NAND guard passed. `opendot-i2c4-clk` `0x00000003 0x00000000 0x00000000 0x00000000`: `i2c_pwr_sel` on parent 3 (`univpll3_d4`) and ungated, `infra_ao_i2c_pwr_bclk`, `infra_ao_ap_dma` and the `imp_iic_wrap_peri` I2C4 gate all on. `0x11009E00` read without a stall (stages `k`/`K` in the trail). Section 2.3 decodes each field.
- **Q6, NAND probe.** `oem board:nand-probe`, twice: `SPI-NAND: Unrecognized SPI-NAND ID: 00 2c 35 2c`, the only recorded line (`opendot-log` `op=nand-probe lines=1 dropped=0 ovf=0`), and `opendot-nand-geom` `err=nand -19`. The controller came up and answered. `mtk_snand_id_probe()` reads the ID twice, first with a dummy byte after `READ ID` and then without one, and logs the second read [S]; `00 2c 35 2c` is the part's dummy output followed by `2c 35`, wrapping. The first read therefore saw `2c 35`, Micron `MT29F4G01ABBFD` (section 2.2), which was not in the table. Patch `0009` adds it.
- **Steps 3–5** (UBI attach, SHA-256, FIT) were skipped, because the probe failed.
- **Q10.** With Vol+ released, `opendot-i2c4-scan` and `opendot-volplus` answered `err=clk -5`: the Run 1 guard accepted only `i2c_pwr_sel` 0. The controller was not probed (no `x` in the trail).
- **Q7, scratch survival.** `oem board:nonrst-set` writes `NONRST_REG` and `NONRST_REG2` [31:16]; [15:0] are kept by design and stayed `0x0003` throughout.

| Reset | Written (`REG` / `REG2`) | After the reset (`REG` / `REG2`) | `WDT_STA` | `boot` | `prev-trail` / `prev-stage` |
|---|---|---|---|---|---|
| `fastboot reboot` (U-Boot's reset through the watchdog driver) | `0xa5a55a5a` / `0xc33c0003` | `0xa5a55a5a` / `0xc33c0003`, kept | 0 | 2 | `ilcgkKnNnNkKkKs` / `nonrst-set` |
| `oem board:wdt-timeout` (a genuine 1 s TOPRGU timeout; BL2's USB window caught the board about 8 s later) | `0x5a5aa5a5` / `0x3cc30003` | `0x5a5aa5a5` / `0x3cc30003`, kept | 0 | 3 | `ilcgsw` / `wdt-timeout` |
| power cut for 10 s | `0xdeadbeef` / `0xbeef0003` | `0x00000000` / `0x00000003`, cleared | 0 | 1 | `-` / `-` |

- **What Q7 shows.** All 32 bits of `NONRST_REG` and bits [31:16] of `NONRST_REG2`, which include `FAIL_COUNT` [19:16], survive U-Boot's own reset and a genuine watchdog timeout, and a power cut clears them. BL2 writes `NONRST_REG2` [1:0] = 3 on every one of these boots. `OD_STATE` [15:8] was not written, so its survival is not measured yet. `WDT_STA` read 0 even after the genuine timeout, so on this path it cannot tell a watchdog reset from any other: Design A must not depend on it, and it does not (E2 only logs it, section 5.5). The telemetry record, and so the `minidump` RAM, survived the watchdog timeout as well (`boot` 2 → 3).
- **Trails.** `ilcgkKnNnNkKkKs`: init, late init, `bootcmd`, gadget bind, the baseline `0x11009E00` read, two NAND probes, two more `0x11009E00` reads from repeated `getvar opendot-i2c4-clk` requests (Run 1's guard for the scan and the CPLD read never read the gate), `nonrst-set`. `ilcgsw`: `nonrst-set`, then `wdt-timeout`, whose stage was the last one written before the reset.
- **Restore.** `oem board:nonrst-set 0 0`, then `opendot-nonrst-now` `0x00000000 0x00000000 0x00000003`; the unit was powered off.

**Run 2, 2026-12-18 [P].** `u-boot-phase2-ro-ubi.bin` from commit `a20f064` (414,432 B; 417,792 B as the BL2 download image), on the USB test unit and the Mac of section 3.7. Two RAM loads through BL2's USB download path, each after a cold power-on (the second after an 8 s power cut, below). OpenDot U-Boot wrote no NAND, and no warm reset followed the NAND probe: the session ended with a full power cut.

- **Baseline** (first cold power-on): as in Run 1. `serialno` `opendot-phase2`, `opendot-build` `phase2-ro-ubi 2026.10`, `opendot-el` 3, `opendot-relocaddr` `0x5ff7e000`, `opendot-boot` 1, `opendot-wdt-sta` 0, `opendot-nonrst-now` `0x00000000 0x00000000 0x00000003`, `opendot-prev-trail` and `opendot-prev-stage` `-`.
- **Clocks.** `opendot-nand-clk` `0x00000000 0x02030402`, as in Run 1. `opendot-i2c4-clk` `0x00000003 0x00000000 0x00000000 0x00000000 0x00180000`: the four Run 1 fields again, then `univpll` `CON1` `0x00180000`, so PCW `0x180000` and post-divider field 0: `univpll` 2,496,000,000 Hz and `univpll3_d4` 124,800,000 Hz, the rate of the DT stand-in (section 2.3).
- **Q10, I2C4 scan.** `getvar opendot-i2c4-scan` lost the USB device after 0.113 s (`usb_read failed with status e00002ed` on the host). The guard had passed, because a refusal answers `err=clk -5` and resets nothing. It was no hang either: the SoC reset at once, long before the 15 s watchdog. The USB loader was not armed, so BL2's USB window passed and BL2 booted from NAND; the next requests (`opendot-volplus`, `opendot-telemetry`) were answered `Variable not implemented` by the stock U-Boot 2019.04 in its own fastboot mode, up within about 10 s, probably because `NONRST_REG2` [3:0] still held 3 [A]. The way back was an 8 s power cut and a new RAM load. The power cut cleared DRAM, so `opendot-prev-trail` and `opendot-prev-stage` read `-`, and the record cannot tell whether the reset came in stage `x` (the controller probe) or `y` (the scan). Lesson, now in the bench order: arm the loader before every request that can reset the SoC, so a warm reset comes back into this RAM U-Boot with the record intact.
- **Q10, root cause [S]** (from the code at `v2026.10`; the lost record leaves it unconfirmed on hardware):
  1. `mtk_i2c` has no `probe_chip` operation, so `dm_i2c_probe()` ends in `i2c_probe_chip()` (`drivers/i2c/i2c-uclass.c:283-289`), which sends one message with `len = 0` and `buf = NULL`.
  2. `mtk_i2c_transfer()` makes it an address-only write (`drivers/i2c/mtk_i2c.c:731-740`), and `mtk_i2c_do_transfer()` calls `flush_cache((ulong)msgs->buf, msgs->len)` without checking either (`mtk_i2c.c:571`): `flush_cache(0, 0)`.
  3. That is `flush_dcache_range(0, 0)` (`arch/arm/lib/cache.c:22-25`, `arch/arm/cpu/armv8/cache_v8.c:926-929`), and `__asm_flush_dcache_range` (`arch/arm/cpu/armv8/cache.S:173-188`) issues one `dc civac` before it compares the address with the end: a clean and invalidate of the line at virtual address 0.
  4. `mt8519_mem_map` (`src/arch/arm/mach-mediatek/mt8519/init.c`) maps nothing below `0x0c000000`. The other MediaTek ARMv8 targets use `armv8-mem-map.c`, which maps from address 0 as device memory, so the same call is harmless there. Here the MMU and the D-cache are on (`SYS_DCACHE_OFF` is not set), so `dc civac` at an unmapped address takes a translation fault: a synchronous abort, `do_sync()` (`arch/arm/lib/interrupts_64.c:195-207`), `panic()` and, with `PANIC_HANG` not set, `do_reset()` (`lib/panic.c:21-30`), the watchdog driver's immediate reset.

  The first address of the scan, `0x08`, takes this path, which fits 0.113 s; 112 transfer timeouts of 50 ms would take more than 5 s. Checked and not the cause: the `i2c4` ranges `0x11008000`/`0x1000` and AP_DMA `0x11000480`/`0x80` are those of echo64's `mt8519.dtsi` (lines 395–405 on `main`) and lie in the mapped device range `0x0c000000`–`0x12000000`; the `mt_i2c_regs_v3` offsets are the ones echo64's Linux patch `0004` gives `mt8519_compat` (slave address at `0x94`); the guard covers every I2C4 gate. One more difference from Linux, not needed to explain the reset: U-Boot writes `REG_DCM_EN` (`0xF88`) on every controller init (`mtk_i2c.c:314`), and Linux never does on MT8519 (`.dcm = 0` in patch `0004`). `opendot-volplus` reads the CPLD register with real buffers in DRAM, so it does not take this path. The fix belongs in a follow-up, not in this build: no cache maintenance for a zero-length message in `mtk_i2c` (an upstream bug on any target that does not map address 0), or a scan that probes with a one-byte read. Mapping address 0 in `mt8519_mem_map` would only hide it. Whether AP_DMA accepts an address-only transfer with length 0 and address 0 is untested [A].
- **Q10 follow-up (`opendot-volplus` check), 2026-12-18 [P].** A third RAM load of the same `u-boot-phase2-ro-ubi.bin` (commit `a20f064`), with the loader armed before every request in case of a reset. It skipped `opendot-i2c4-scan` and `nand-probe`, so it wrote no NAND. `opendot-i2c4-clk` read `0x00000003 0x00000000 0x00000000 0x00000000 0x00180000`, as above. `opendot-volplus` was read twice and answered `reg=0x1e volup=0 voldown=0` both times, with no button touched: CPLD `0x08`, register `0xF0`, over I2C4 with mainline `mtk_i2c` (`regs_v3`, `dma_sync` 0, `ltiming_adjust` 1, the 124.8 MHz `univpll3_d4`, AP_DMA at `0x11000480`). `0x1e` has bits 2 (Vol+) and 3 (Vol−) set, so both buttons read released (active-low), and `(0x1e & 0x0c) == 0x0c` is not the held pattern `0x08` of E3 (section 5.5). Then `opendot-nonrst-now` `0x00000000 0x00000000 0x00000003` and `opendot-log` `op=- lines=0 dropped=0 ovf=0`. No reset and no error; the session ended with a full power cut.
  - **What it shows.** `mtk_i2c` with AP_DMA works on MT8519 for messages with real DRAM buffers (`len > 0`), and BL2 leaves the I2C4 pinmux usable (the pinmux register itself was not read). The reset of `opendot-i2c4-scan` is therefore confined to the zero-length probe of `dm_i2c_probe()` and its `flush_cache(0, 0)` (above). Production Design A never takes that path: it only reads CPLD `0x08` register `0xF0`.
  - **Still untested.** `opendot-volplus` with Vol+, and then Vol−, physically held, to confirm that the active-low bit clears on a press.
- **Q6, NAND probe** (after the power-cut reload: `opendot-boot` 1, `prev-trail` `-`). `oem board:nand-probe` answered `OKAY` in 0.299 s: `opendot-nand-id` `SPI-NAND: MT29F4G01ABBFD (512MB)`, `opendot-nand-geom` `sz=0x20000000 eb=0x40000 pg=0x1000 oob=256 parts=8 ro=1`, and `opendot-log` `op=nand-probe lines=1 dropped=0 ovf=0`, the model line alone: no `Failed to enable quad spi` or `Failed to disable On-Die ECC engine`.
- **UBI attach.** `oem board:ubi-attach` answered `OKAY` in 0.929 s: `opendot-ubi-info` `ro=1 vols=18 pebs=2027 bad=0 leb=258048 minio=4096`. Its 11 recorded lines include `ubi0: MTD device 8 is write-protected, attach in read-only`, VID header offset 2048, `good PEBs: 2027, bad PEBs: 0, corrupted PEBs: 0`, 17 user volumes and 1 internal one, a maximum and mean erase counter of 3 and 1, and 0 available PEBs. No ECC, VID header or EC header error was logged, with Continuous Read on (section 2.2).
- **Volumes** (`opendot-ubi-vol:<n>`; every one dynamic, used bytes equal to reserved bytes; the LEB counts match section 1.1):

| ID | Volume | Bytes | LEBs | ID | Volume | Bytes | LEBs |
|---|---|---|---|---|---|---|---|
| 0 | `uboot_a` | 1,032,192 | 4 | 9 | `system_a` | 131,088,384 | 508 |
| 1 | `uboot_b` | 1,032,192 | 4 | 10 | `system_b` | 131,088,384 | 508 |
| 2 | `tee1` | 774,144 | 3 | 11 | `cache` | 5,160,960 | 20 |
| 3 | `tee2` | 774,144 | 3 | 12 | `userdata` | 204,115,968 | 791 |
| 4 | `idme_nand` | 258,048 | 1 | 13 | `mcupm_a` | 516,096 | 2 |
| 5 | `persist` | 5,160,960 | 20 | 14 | `mcupm_b` | 516,096 | 2 |
| 6 | `misc` | 258,048 | 1 | 15 | `scp_a` | 1,290,240 | 5 |
| 7 | `boot_a` | 13,676,544 | 53 | 16 | `scp_b` | 1,290,240 | 5 |
| 8 | `boot_b` | 13,676,544 | 53 | | | | |

- **FIT metadata and SHA-256.** Twelve volumes read whole in under 3 s, each with `opendot-ubi-readlen` `err=0 first=-1 rc=0` and its full length. Every A/B pair is byte-identical. `misc` and `cache` were among them; their digests belong to this unit and stay off the repository. `idme_nand`, `persist`, `system_*` and `userdata` were not read. The digest is that of the whole volume (`used_bytes`), not of the FIT alone:

| Volumes | FIT bytes | `arb` | Timestamp (UTC) | Description | Images | SHA-256 of each volume |
|---|---|---|---|---|---|---|
| `uboot_a`, `uboot_b` | 990,352 | 2 | `1780030165` (2026-05-29 04:49:25) | `U-Boot fitImage for Mediatek SOC` | `kernel-1` | `4108108679d85f6fcd4dea82e94e4936b151ff0489ca9533a31ff8cb7368204f` |
| `tee1`, `tee2` | 644,136 | 2 | `1709884863` (2024-03-08 08:01:03) | `U-Boot fitImage for //` | `tee_1`, `trustedos_1` | `b91f0c7e15fac777beff60ef319a6850f595a6345184bf842389edd75ae664a7` |
| `boot_a`, `boot_b` | 10,065,061 | - | `1781245689` (2026-06-12 06:28:09) | `FIT BootImage for Cannoli` | 7: `kernel-1`, `ramdisk-1`, `fdt-hvt`, `fdt-evt-aluminum` and 3 more | `ae0d3ba1bff2e6993d1df18da5b175c1578afa0759d0fddc01511561d7f9abf3` |
| `scp_a`, `scp_b` | 1,024,508 | 0 | `1758727786` (2025-09-24 15:29:46) | `U-Boot fitImage for scp` | `kernel-1`, `ramdisk-1` | `eee02d31595afa378f94a76ea08c160fe434bb2e5616bc5f76599af9146f8502` |
| `mcupm_a`, `mcupm_b` | 122,348 | 0 | `1647294583` (2022-03-14 21:49:43) | `U-Boot fitImage for mcupm` | `kernel-1` | `054cee5afda7a34af6de4a822b9cb49d0bade1386aca42b464a0fa63733ecc6f` |

- **Firmware level.** The unit already runs a June 2026 Fire OS release, and both `uboot_*` and `tee*` declare `anti-rollback-version` 2, the value OpenDot's Phase 4b FIT declares (section 3.5). This unit therefore needs no stock firmware update before Phase 4b, and nothing has to declare more than 2.
- **End.** `opendot-ubi-info` read the same after the reads, and `opendot-nonrst-now` `0x00000000 0x00000000 0x00000003`. The unit was then powered off at the plug, with no warm reset after `nand-probe`. Q7 was not repeated.

**Run 3 checks** (needs the I2C4 fix above):
1. Arm the loader, then `opendot-volplus` with Vol+ held, then with Vol− held; it sends no zero-length message, so it can also run before the fix. The released reading is done (`reg=0x1e`, Q10 follow-up above).
2. With patch `0011` and the loader armed, `opendot-i2c4-scan`: it must answer `none` without a reset. A scan that finds devices would need one-byte reads instead of zero-length probes; none is planned. If the SoC resets anyway, read `opendot-prev-trail` and `opendot-prev-stage` in the RAM boot that follows.
3. The open criteria of gate 2 (section 7.2).

### 3.9 Phase 3 RAM Linux build (`phase3-ram-linux`)

`u-boot-phase3-ram-linux.bin` is the `phase2-ro-ubi` build, with every Phase 1 and Phase 2 diagnostic, plus a handoff that lets `fastboot boot` start Linux 6.12 from this RAM U-Boot. BL2's USB download path enters U-Boot at EL3 with no BL31 (Q8), so nothing would answer the kernel's SMCs or set up the secure side of the GIC; this build does both at EL3 and drops to EL2 for the kernel. Bench Run 1, at the end of this section, ran it on the USB test unit and passed T1, T2 and T3. The production path is untouched: the main `u-boot.bin` and the Phase 1 and 2 builds enable none of it, and a gate checks that (below).

**Files.**
- `fragments/phase3-ram-linux.config`: `EXPERT`, `ARMV8_PSCI` and `MT8519_EL3_LINUX`, appended after `fragments/phase2-ro-ubi.config`. `build()` in `tools/build-bootloader.sh` now takes each fragment as its own argument (no word splitting of paths) and checks every line of each against `.config`. Same DT as Phase 2 (`mt8519-cannoli-phase2.dts`).
- Patch `0010`: `MT8519_EL3_LINUX` in `arch/arm/mach-mediatek/Kconfig`, which depends on `ARMV8_PSCI` and not `ARMV8_PSCI_RELOCATE` and selects `GICV3` and `GICV3_SUPPORT_GIC600`. `GICV3` has no prompt, so a fragment line alone cannot set it.
- `src/include/configs/mt8519.h`: `GICD_BASE` `0x0c000000` and `GICR_BASE` `0x0c040000`, the two `reg` ranges of `interrupt-controller@c000000` in `mt8519-cannoli.dts` and echo64's `mt8519.dtsi` (`arm,gic-v3`, one redistributor region, no ITS).
- `src/arch/arm/mach-mediatek/mt8519/el3.S` and `el3-dt.c`, built only with `MT8519_EL3_LINUX`.
- `src/board/opendot/cannoli/`: `cannoli.c` sets `fastboot_bootcmd` and adds the `opendot_fit_addr` command, and `telemetry.c` the identity, all only with `MT8519_EL3_LINUX`; `opendot_diag.c` adds the boot image header check `od_bootimg_fit_addr()` (host-tested in `tests/test_opendot_diag.c`); `diag.c` and `opendot_diag.c` add `opendot-pstore`, also to `phase2-ro-ubi`.
- `tools/make-ram-linux-fit.sh`: the RAM Linux FIT (below).

**SMCs at EL3** (`ARMV8_PSCI`, `arch/arm/cpu/armv8/psci.S` and `cpu.c` at `v2026.10`) [S].
- `boot_jump_linux()` calls `armv8_setup_psci()` just before `armv8_switch_to_el2()`. At EL3 it installs `el3_exception_vectors` in `VBAR_EL3`; at any other level it returns at once.
- With `ARMV8_PSCI`, `armv8_switch_to_el2_m` writes `SCR_EL3` without `SMD` (`arch/arm/include/asm/macro.h:191-198`), so an SMC from EL2 traps to EL3.
- The kernel's first SMC is the `MTK_SIP_KERNEL_BOOT` call of patch 0006 (`0x82000115`, SMC32 SiP). An SMC from AArch64 traps with exception class `0x17`, so `handle_sync` branches to `handle_smc64`; bit 30 of the ID is 0 (an SMC32 call), so `handle_smc64` branches to `handle_smc32`, and `handle_smc32` sends any ID outside `0x84000000–0x8400001F` to `handle_svc`, and with no `DECLARE_SECURE_SVC` entry the SiP table is empty, so `handle_svc` sets `x0 = 0xFFFFFFFF` and `eret`s to the instruction after the `smc`. That is `after_mtk_sip_boot`, where patch 0006 reloads `x0` from `0x444f0020` and clears `x1`–`x3`. The path clobbers `x9`, `x10`, `x12`, `x14` and `x15`, which the kernel does not use there, and touches no memory: it runs with the EL3 MMU off, from U-Boot's relocated image. Any later SiP call, from a driver, gets the same `0xFFFFFFFF`; a PSCI function ID would reach U-Boot's default PSCI table, whose weak handlers answer `NOT_SUPPORTED`, but with `/psci` disabled (below) the kernel issues none.
- `ARMV8_SECURE_BASE` stays unset: the secure text, its data and a 4 KiB stack (4 CPUs × 1 KiB) stay in U-Boot's image, page-aligned (`arch/arm/cpu/armv8/u-boot.lds`), and move with it to the top of DRAM. A separate base would have to be in `mt8519_mem_map`, and the only free candidate, the secure carve-out `0x42fc0000–0x43340000`, is deliberately unmapped (section 4.2).

**GICv3 secure init, EL3 only.** `el3.S` replaces the weak `lowlevel_init` of `start.S`: `switch_el` branches past everything at EL2 and EL1; at EL3 it calls `gic_init_secure(GICD_BASE)` and `gic_init_secure_percpu(GICR_BASE)` (`arch/arm/lib/gic_64.S`). These enable group 0 and both group 1s with affinity routing, put every SPI, SGI and PPI in group 1 non-secure, wake the CPU's redistributor, and set `ICC_SRE_EL3`/`EL2` so that the kernel can use the system-register interface. Upstream's GIC-600 power-up in `gic_init_secure_percpu` (`GICV3_SUPPORT_GIC600`, `gic_64.S:97-100`) writes 0 to `GICR_PWRR` and then waits on bit 1 (`RDAG`) instead of bit 0 (`RDPD`), and does not wait for a group power transition to finish. So `el3.S` powers CPU 0's redistributor at `GICR_BASE` up itself before that call, with two bounded loops of at most `0x100000` reads each: it waits until `RDGPD` (bit 2) equals `RDGPO` (bit 3), writes 0 to `GICR_PWRR` (`GICR_BASE + 0x24`) and runs `dsb sy`, then waits until `RDPD` (bit 0) reads 0. When a loop runs out, U-Boot goes on instead of hanging before USB. Upstream's own write and bit-1 wait then follow unchanged, now after the power-up, as does its `GICR_TYPER` walk. The loops use `x9`–`x12` only, as `gic_init_secure` and `gic_init_secure_percpu` do, and `x29` keeps the return address. The GIC model is not known [A]: the four Cortex-A55 make GIC-600 likely, and on a GIC-500 `GICR_PWRR` (offset `0x24`) is reserved, reads as zero and ignores the write, so both loops end on their first read.

**`smp_kick_all_cpus`.** Selecting `GICV3` also activates the weak `smp_kick_all_cpus` of `arch/arm/cpu/armv8/start.S`, which `do_nonsec_virt_switch()` (`arch/arm/lib/bootm.c:148-152`) calls just before the switch to EL2: at EL3 it writes `ICC_ASGI1R_EL1` with `IRM` set (`gic_kick_secondary_cpus`), a broadcast of SGI 0 to every other CPU. It is harmless while CPUs 1–3 stay powered off: no spin table or `ARMV8_MULTIENTRY` code waits for it, and nothing powers them on.

**`MDCR_EL3`.** `el3.S` also replaces the weak `armv8_switch_to_el2_prep` (`arch/arm/cpu/armv8/transition.S`), which `armv8_switch_to_el2()` calls first. At EL3 it writes `MDCR_EL3 = 0`: its reset value is not architecturally defined, and with `TDOSA`, `TDA` or `TPM` set, the kernel's `oslar_el1` and `mdscr_el1` writes in `__cpu_setup` and the PMU probe would trap to EL3, where `handle_sync` spins. It uses `x6` only, as `armv8_switch_to_el2` does, and keeps `x0`–`x5`.

**Kernel device tree** (`el3-dt.c`). `arch_fixup_fdt()` calls `psci_update_dt()` (`arch/arm/lib/bootm-fdt.c:64-69`) from `image_setup_libfdt()`, before `ft_board_setup()` (`boot/image-fdt.c:659`, `691`). The weak version in `arch/arm/cpu/armv8/cpu-dt.c` would run `fdt_psci()`, which sets `enable-method = "psci"` and an `okay` `/psci` node. The MT8519 one, at EL3 only:
- sets `status = "disabled"` on `/psci` and `/firmware/optee` when they exist, so the kernel finds no PSCI (no `CPU_ON`: one CPU, `nproc` 1, as section 4.3 expects) and does not probe OP-TEE;
- adds `[__secure_start, __secure_end)` as a `/memreserve/` entry, as the weak version does, so that the kernel never allocates the page that holds `VBAR_EL3`. Both ends are page-aligned in the link and U-Boot relocates by whole pages, and a gate checks the alignment;
- returns a libfdt error if any step fails; then `image_setup_libfdt()` fails and `boot_prep_linux()` panics (`FDT creation failed!`) and resets.

At EL2 or EL1 it returns 0 and changes nothing. Without PSCI the kernel resets through `mtk_wdt`'s restart handler.

**`fastboot boot`** [S]. On the device, `fastboot boot` is a download into the fastboot buffer and `fastboot_boot()` (`drivers/fastboot/fb_common.c:151-177`): it runs `${fastboot_bootcmd}` if set, else `bootm <buffer>` and a reset if `bootm` returns. The AOSP host tool, however, does not send a file that lacks the `ANDROID!` magic as it is: it wraps it in a boot image first (`creating boot image...`, header version 0 with a 2048-byte page by default, checked in `fastboot` 37.0.1). The FIT then starts one page into the buffer, and a plain `bootm <buffer>` would find an Android image whose kernel is a FIT. So `board_late_init()` of this build sets `od_fit` to the buffer address and `fastboot_bootcmd` to `opendot_fit_addr; bootm ${od_fit}`. The board command `opendot_fit_addr` passes the buffer to `od_bootimg_fit_addr()` and sets `od_fit` in hex to what it returns: the buffer address plus `page_size` when the header is valid, else the buffer address itself (a raw FIT, or anything else, which `bootm` then checks and refuses). The header is valid when it starts with `ANDROID!`, its version (offset `0x28`) is at most 2, its `page_size` (offset `0x24`) is 2048, 4096 or 16384, its `kernel_size` (offset `0x08`) is not 0, and `page_size + kernel_size` fits the 16 MiB buffer (compared without overflow). The host tests cover header versions 0 to 2 with each page size, a raw FIT, versions 3 and 4, bad page sizes, a zero `kernel_size` and sizes past the buffer. If that `bootm` returns, `fastboot_boot()` returns too, the fastboot loop ends and `bootcmd` goes on to `opendot_telem post-usb; reset`. `bootm` takes the FIT's default configuration and checks every image's SHA-256 (`fit_image_load()`). `FIT_SIGNATURE` stays `y` from the defconfig, but the control DTB has no `/signature` node (gated), so `fit_config_verify()` requires no key and an unsigned FIT boots (`boot/image-fit-sig.c:685-690`). The kernel is decompressed with `GZIP` to its load address within `SYS_BOOTM_LEN` `0x8000000` (128 MiB, gated ≥ 64 MiB), and `booti_setup()` keeps it at `0x40200000` (2 MiB-aligned, `text_offset` 0). The buffer stays at `0x47000000`, 16 MiB, as in Phases 1 and 2: the `loadaddr` window at `0x48200000` is where `opendot-ubi-fit` reads FITs, and gate 5 keeps the two apart. With the 11.3 MB `cannoli-612-Image` of the PR #4 build, the FIT is 5.7 MB. `board_prep_linux()` writes telemetry stage `b` (`linux`) after the DT fixups and before the jump.

**`fastboot getvar opendot-pstore`** (`diag.c`, formatter `od_fmt_pstore()` in `opendot_diag.c`, in the Phase 2 and 3 builds). It reads the three 32-bit header words (`sig`, `start`, `size`) of the ramoops console zone at `0x4449f000` and answers `sig=0x43474244 start=<n> size=<n>`, or `empty sig=0x<value>` when the signature is not Linux's `PERSISTENT_RAM_SIG`. The address: `ramoops@44410000` is `0xe0000` B with `console-size` `0x40000`, `ftrace-size` `0x1000`, `pmsg-size` `0x10000` and `record-size` `0x1000` (`mt8519-amazon-common.dtsi:45-53` on `main`). Linux's `ramoops_probe()` places the dump zones first, `0xe0000 − 0x40000 − 0x1000 − 0x10000 = 0x8f000` B (143 records), then the console zone, so it starts at `0x44410000 + 0x8f000 = 0x4449f000`, the address of the forced `earlycon=ramoops,mmio32,0x4449f000`. It lies in the mapped DRAM range `0x43340000–0x48000000` of `mt8519_mem_map`. A plain read, so no telemetry stage.

**RAM Linux FIT** (`tools/make-ram-linux-fit.sh --image Image --dtb mt8519-amazon-cannoli-ram.dtb --out ram-linux.itb`; the runs below used `mt8519-amazon-cannoli-ro.dtb`, which was read-only for every partition until the [write guard](buildroot.md#writes-to-nand)). It checks that `mkimage` and `dtc` are installed, the arm64 `Image` magic, that `text_offset` is 0 and bit 3 of `flags` is set (with both, `booti_setup()` keeps the kernel at `0x40200000`; without bit 3 it would move it to the start of DRAM, and a non-zero `text_offset` would shift it), and that `0x40200000 + image_size` stays at or below `0x42fc0000` (section 4.2). It reads the 64-bit header fields byte by byte as little-endian, whatever the host's byte order. Then it builds:
- `kernel-1`: the `Image`, gzip-compressed, `load` = `entry` = `0x40200000`;
- `fdt-1`: the DTB, byte-identical, `load = <0x46000000>`. In place inside the FIT it would sit on a 4-byte boundary only, and `boot_relocate_fdt()` with `fdt_high = ~0` grows it by `SYS_FDT_PAD` over the bytes that follow it;
- `ramdisk-1`: the overlay initramfs, gzip-compressed, `compression = "none"` (the kernel unpacks it; `RD_GZIP` is on by default and not disabled in `mt8519-612-base.config`), `load = <0x52000000>`;
- each with a SHA-256 hash, one configuration `conf-1`. `mkimage` runs with `SOURCE_DATE_EPOCH` (0 by default), the archive is written byte by byte in `newc` format and gzip runs with `-n`, so with GNU `gzip` the same inputs give the same FIT. Apple's and the BSDs' `gzip` emit different bytes, so a FIT built with them differs from one built on Linux. The script fails when the FIT and two 4 KiB pages of boot image header and padding would not fit the 16 MiB fastboot buffer, and prints the SHA-256 of the `Image`, the DTB, the overlay and the FIT.

**Overlay `/init`.** The kernel's forced command line has `rdinit=/init`, and the built-in stage-1 initramfs (`buildroot/board/cannoli/stage1/`) is unpacked first; the FIT ramdisk is unpacked over it and replaces only `/init`. The new `/init` uses only what stage 1 links into `/bin` (`sh`, `cat`, `grep`, `mount`, `sleep`, …, `assemble.sh` on `main`) and shell builtins; `busybox dmesg` and `busybox setsid -c` are used only when present. It:
- mounts `/proc`, `/sys`, `devtmpfs` and `pstore` at `/sys/fs/pstore`;
- writes `opendot-ramtest: up` to `/dev/kmsg` and to `/dev/pmsg0` when it exists;
- logs to `/dev/kmsg` `/proc/version` (for `uname -a`), the online CPUs and the `processor` count (for `nproc`), `/proc/cmdline`, `/proc/uptime`, the files in `/sys/fs/pstore` and the `dmesg` lines with `mtk_wdt`, `mtk-snfi`, `spi-nand`, `ubi`, `ttyGS` or `mtu3`;
- opens `/dev/watchdog` right after `log up` and feeds it every 5 s from a background loop, because the kernel feeds an unopened watchdog for at most 120 s (section 5.5); it does not start stage 1's `opendot-watchdogd`. The FITs of the bench runs before this change never opened it. If the device is missing, does not open or refuses a write, it logs `watchdog not fed from here, the board resets soon` and leaves the board to the hardware. The loop holds the only open descriptor, so another program on the RAM system gets `EBUSY`;
- attaches no UBI and opens no MTD device;
- waits for `/dev/ttyGS0` (`USB_G_SERIAL`, `0525:a4a7`) and runs `sh` on it in a loop, so a reconnected host gets a new shell.

**Gates.**
- `phase3-ram-linux` passes every gate of section 3.8, with its own identity: `opendot-build` `phase3-ram-linux <version>` and `serialno` `opendot-phase3`, and neither Phase 1 nor Phase 2 identity (`telemetry.c`).
- `EXPERT`, `ARMV8_PSCI`, `MT8519_EL3_LINUX`, `GICV3`, `GICV3_SUPPORT_GIC600`, `GZIP`, `FIT`, `SHA256`, `CMD_BOOTM` and `CMD_BOOTI` are `y`; `ARMV8_PSCI_RELOCATE`, `ARMV8_SECURE_BASE`, `ARMV8_MULTIENTRY`, `ARMV8_SPIN_TABLE`, `ARMV8_SWITCH_TO_EL1`, `ARMV8_EA_EL3_FIRST`, `SKIP_LOWLEVEL_INIT` and `OPTEE_LIB` are unset; `SYS_BOOTM_LEN` ≥ 64 MiB.
- Its `.config` differs from that of `phase2-ro-ubi` in exactly these lines, so `EXPERT` or a new `select` cannot flip another default unnoticed (`EXPERT` is already `y` in `phase2-ro-ubi`): `# CONFIG_ARMV8_PSCI is not set` and `# CONFIG_GICV3_SUPPORT_GIC600 is not set` go, and `CONFIG_ARMV8_PSCI=y`, `CONFIG_ARMV8_PSCI_CPUS_PER_CLUSTER=0`, `CONFIG_ARMV8_PSCI_NR_CPUS=4`, `CONFIG_GICV3=y`, `CONFIG_GICV3_SUPPORT_GIC600=y` and `CONFIG_MT8519_EL3_LINUX=y` come.
- `el3_exception_vectors`, `psci_setup_vectors`, `gic_init_secure` and `gic_init_secure_percpu` are linked; `lowlevel_init` and `armv8_switch_to_el2_prep` are the strong (`T`) MT8519 symbols; `psci_update_dt` is not weak, neither `fdt_psci` nor its `couldn't find /cpus` string is linked, and `/firmware/optee` is in `u-boot.bin` (with `CONFIG_LTO`, GCC may inline or localize the strong `psci_update_dt()`, so its symbol type proves nothing); the `opendot_fit_addr` command is linked and `opendot_fit_addr; bootm ${od_fit}` is in `u-boot.bin`; `__secure_start` and `__secure_end` are page-aligned; the control DTB has no `/signature`.
- `make-ram-linux-fit.sh` runs with the `mkimage` of this build on a 4 KiB synthetic arm64 `Image` and `u-boot-phase3-ram-linux.dtb`: the FIT has `conf-1`, a gzip kernel at `0x40200000`, the DTB at `0x46000000`, the ramdisk at `0x52000000` and a SHA-256 on each, and two runs give the same bytes. It must refuse an `Image` with `text_offset` `0x80000` and one whose `flags` lack bit 3.
- The main, `ram-bringup`, `phase1-usb` and `phase2-ro-ubi` builds have none of `ARMV8_PSCI`, `MT8519_EL3_LINUX`, `GICV2`, `GICV3`, `GICV3_SUPPORT_GIC600`, `ARMV8_MULTIENTRY` or `ARMV8_SPIN_TABLE`, none of the four EL3 symbols above, no `opendot_fit_addr` command and, since Phase 3 PR C, none of the strings `ab-dryrun`, `ab-chosen` and `opendot-ab` (section 3.10).
- `SHA256SUMS` adds `u-boot-phase3-ram-linux.bin`, `.dtb` and `.config`. The CI artifact holds only `SHA256SUMS` and the `.config` files; the binaries come from a local build. CI also runs `sh -n` and `shellcheck` on `make-ram-linux-fit.sh`.

**Bench tests** (RAM only, USB test unit, loader armed before each step that can reset; never on `echo1`):
- **T1, boot.** Load `u-boot-phase3-ram-linux.bin` as in section 3.8, check `getvar opendot-build` and `opendot-el` 3, then `fastboot boot ram-linux.itb` (default page size). Pass: the host sees `0525:a4a7` and a shell on its serial port; `dmesg` has `opendot-ramtest: up`, `CPU: All CPU(s) started at EL2`, one CPU, the `mtk_wdt` probe, no `psci: probing for conduit method` or `psci: PSCIv` line, and the three lines `psci: no cpu_on method, not booting CPU1` to `CPU3`; the system is still up after 60 s (the watchdog is fed). In the next RAM U-Boot, `opendot-prev-trail` ends in `b` and `opendot-prev-stage` is `linux`.
- **T2, read-only NAND from Linux.** In the T1 shell: `/proc/mtd`, `/sys/class/mtd/mtd<n>/flags` without `0x400`, `ubiattach -d 0 -m <n>` and `/sys/class/ubi/ubi0/ro_mode` 1, then the SHA-256 of the volumes of section 3.8 (`busybox sha256sum /dev/ubi0_<id>` if stage 1's BusyBox has it) against `opendot-ubi-sha1`/`sha2`: the open criterion of gate 2 (section 7.2). Mounting, `ubiupdatevol` and any write stay out.
- **T3, pstore across a warm reset.** From the T1 shell, `reboot -f` (a reset through `mtk_wdt`). In the RAM U-Boot that follows, `getvar opendot-pstore` must answer `sig=0x43474244` with a non-zero `size`; then `fastboot boot` again, and `/sys/fs/pstore` must hold the previous boot's console. Repeat with a panic (`echo c > /proc/sysrq-trigger`, `panic=5`) for the dump zones and Q7's scratch survival after a Linux panic.
- The time from `bootm` to the `mtk_wdt` probe (Phase 1) is the gap between telemetry stage `b` and the probe line in `dmesg`.

**Bench Run 1, 2026-12-18 [P].** `u-boot-phase3-ram-linux.bin` from commit `3ddc0bc` (PR #13; 424,464 B, SHA-256 `a4d4974f00beb014c8fa4a13083364c938ac05979efd6d3fe6a72feb22360475`; 430,080 B as the BL2 download image) and `cannoli-612-ramtest.itb` (5,691,116 B), built by `make-ram-linux-fit.sh` from the production Linux 6.12 `Image` (SHA-256 `10f90668…`) and `mt8519-amazon-cannoli-ro.dtb` (`60bde479…`), both byte-identical to the production build. USB test unit and the Mac of section 3.7. Four RAM loads of U-Boot through BL2's USB download path (one cold power-on, then one after each Linux reset of T3) and four Linux boots with `fastboot boot`, each with the device up and no hang. Strictly RAM-only: no NAND or other flash write.

- **Baseline** (cold power-on): `opendot-build` `phase3-ram-linux 2026.10`, `opendot-el` 3, `opendot-cntfrq` 13000000, `opendot-dram` `0x20000000`, `opendot-relocaddr` `0x5ff7c000`, `opendot-boot` 1, `opendot-wdt-sta` 0, `opendot-nonrst-reg` 0, `opendot-nonrst-reg2` `0x00000003`, `opendot-prev-trail` and `opendot-prev-stage` `-`, and `opendot-pstore` `empty sig=0x7bc7eff7` (DRAM contents after power-on, not Linux's signature).
- **T1, boot [P].** `fastboot boot cannoli-612-ramtest.itb`: the host wrapped the FIT in a boot image (`Sending 'boot.img' (5560 KB)` `OKAY [0.129s]`, then `Booting` `OKAY`). The fastboot device `18d1:4ee0` went away, and about 2 s later the host saw `0525:a4a7`, `Gadget Serial v2.4` from `Linux 6.12.120-echo64 with mtu3`, at High Speed, with a root shell on its serial port (`/dev/ttyGS0` on the device).
  - `busybox uname -a`: `Linux echo64 6.12.120-echo64 #1 SMP Tue Jun 16 21:01:40 UTC 2026 aarch64 GNU/Linux`. Stage 1 links no `uname` or `nproc` applet, so both ran through `busybox`.
  - **EL2, one CPU.** `CPU: All CPU(s) started at EL2`. `/sys/firmware/devicetree/base/psci/status` and `firmware/optee/status` read `disabled`. `dmesg` has exactly three `psci: no cpu_on method, not booting CPU1` to `CPU3` lines and no `psci: PSCIv` or `psci: probing for conduit method` line, then `smp: Brought up 1 node, 1 CPU`; `busybox nproc` and the `processor` count of `/proc/cpuinfo` are 1. `MemTotal` 483,384 kB.
  - **Watchdog.** `mtk-wdt 10007000.watchdog: Watchdog enabled (timeout=31 sec, nowayout=1)` at 0.618700 s, well inside U-Boot's 15 s timeout. With `/dev/watchdog` never opened, the kernel kept feeding the TOPRGU: Linux stayed up 141 s, until T3's `reboot -f`, with no watchdog reset.
  - **NAND, read-only.** `mtk-snand 11018000.spi: ECC strength: 24 bits per 1024 bytes`, `spi-nand spi0.0: Micron SPI NAND was found.` and `512 MiB, block size: 256 KiB, page size: 4096, OOB size: 256`. `/proc/mtd` lists the eight partitions `brhgptlk_0` to `brhgptlk_3`, `reserve_0` to `reserve_2` and `ubi0` (`0x1fac0000` B); every `/sys/class/mtd/mtd<n>/flags` is `0x0`, without `MTD_WRITEABLE` (`0x400`).
  - **pstore.** `pstore: Registered ramoops as persistent store backend` and `ramoops: using 0xe0000@0x44410000, ecc: 0`; `opendot-ramtest: up` at 1.038 s.
  - **U-Boot side.** In the RAM U-Boot after the reset, `opendot-prev-trail` is `ilcgsb`, ending in `b`, and `opendot-prev-stage` `linux` (below).
- **T2, read-only NAND from Linux [P]** (the T1 shell, before any reset):
  - `ubiattach -m 7`: `ubi0: MTD device 7 is write-protected, attach in read-only mode`, 2027 LEBs of 258,048 B, `good PEBs: 2027, bad PEBs: 0, corrupted PEBs: 0`, 17 user volumes and 1 internal one, maximum and mean erase counter 3 and 1, 0 available PEBs, the scan done in 0.72 s. `/sys/class/ubi/ubi0/ro_mode` 1, and every volume has `corrupted=0`, with the bytes and LEB counts of Run 2 in section 3.8.
  - **SHA-256 cross-check.** `busybox sha256sum /dev/ubi0_<id>` of the ten stock firmware volumes equals, byte for byte, the streaming SHA-256 of Phase 2 Run 2 in U-Boot (section 3.8):

| Volumes | SHA-256 in Linux 6.12 and in Phase 2 U-Boot |
|---|---|
| `uboot_a`, `uboot_b` | `4108108679d85f6fcd4dea82e94e4936b151ff0489ca9533a31ff8cb7368204f` |
| `tee1`, `tee2` | `b91f0c7e15fac777beff60ef319a6850f595a6345184bf842389edd75ae664a7` |
| `boot_a`, `boot_b` | `ae0d3ba1bff2e6993d1df18da5b175c1578afa0759d0fddc01511561d7f9abf3` |
| `scp_a`, `scp_b` | `eee02d31595afa378f94a76ea08c160fe434bb2e5616bc5f76599af9146f8502` |
| `mcupm_a`, `mcupm_b` | `054cee5afda7a34af6de4a822b9cb49d0bade1386aca42b464a0fa63733ecc6f` |

  - **Whole-volume reads.** `busybox dd` read `idme_nand` to its end (63 records of 4096 B, 258,048 B, rc 0; contents not logged), and `misc` (1 LEB), `cache` (20), `system_a` and `system_b` (508 each, 131,088,384 B) likewise, each with rc 0. `dmesg` has no UBI or ECC error after the reads. The digests of `idme_nand`, `misc` and `cache` belong to this unit and were not computed. Nothing was mounted, and no `ubiupdatevol` or other write ran.
- **T3, Linux resets, pstore and Q7 [P].** Before each reset, `oem board:nonrst-set <pattern> <hi16>` wrote the pattern in RAM U-Boot, and `fastboot boot` then started Linux; the reset was sent from the Linux shell. The armed loader had the next RAM U-Boot up 6 to 7 s later. Without PSCI, all three resets go through `mtk_wdt`'s restart handler.

| Linux reset | Written (`REG` / `REG2` [31:16]) | After the reset (`REG` / `REG2`) | `WDT_STA` | `boot` | `prev-trail` / `prev-stage` | `opendot-pstore` |
|---|---|---|---|---|---|---|
| `reboot -f` (at 141 s) | `0x11223344` / `0x5566` | `0x11223344` / `0x55660003`, kept | 0 | 2 | `ilcgsb` / `linux` | `sig=0x43474244 start=18231 size=18231` |
| `echo b > /proc/sysrq-trigger` | `0x22334455` / `0x6677` | `0x22334455` / `0x66770003`, kept | 0 | 3 | `ilcgsb` / `linux` | `sig=0x43474244 start=17313 size=17313` |
| `echo c > /proc/sysrq-trigger` (panic, `panic=5`) | `0x33445566` / `0x7788` | `0x33445566` / `0x77880003`, kept | 0 | 4 | `ilcgsb` / `linux` | `sig=0x43474244 start=18531 size=18531` |

  - **pstore in Linux.** After `reboot -f`, the next Linux had `/sys/fs/pstore/console-ramoops-0` of 18,231 B, the size U-Boot reported, ending in `[  141.081759] reboot: Restarting system`, and `pmsg-ramoops-0` of 20 B holding `opendot-ramtest: up`. After `sysrq b`, `console-ramoops-0` was 17,313 B, again U-Boot's size, ending in `[   23.965015] sysrq: Resetting`. After the panic only U-Boot's `opendot-pstore` was read (18,531 B); the console and the dump zones (`dmesg-ramoops-*`) of the panic were not listed in Linux.
  - **What T3 shows for Q7.** All 32 bits of `NONRST_REG` and bits [31:16] of `NONRST_REG2`, `FAIL_COUNT` [19:16] included, survive Linux `reboot -f`, `sysrq b` and a panic, as they survive U-Boot's reset and a watchdog timeout (section 3.8). BL2 again wrote `NONRST_REG2` [1:0] = 3. `WDT_STA` read 0 after all three, as in Phase 2 Run 1. The telemetry record survived each reset (`boot` 2, 3, 4). `ilcgsb` is init, late init, `bootcmd`, gadget bind, `nonrst-set` and `linux`, the stage `board_prep_linux()` writes before the jump.
- **`bootm` to the `mtk_wdt` probe (Phase 1).** The probe line has the kernel timestamp 0.618700 s; with the FIT checks and the decompression in `bootm`, the whole path from `Booting OKAY` to the gadget serial port took about 2 s. That is far inside U-Boot's 15,984 ms cap, so the cap stays (section 5.5).
- **Restore.** `oem board:nonrst-set 0 0`, then `opendot-nonrst-now` `0x00000000 0x00000000 0x00000003`; one more `fastboot boot` of the FIT, then the unit was powered off at the plug.

### 3.10 Design A readiness (Phase 3 PR C)

Phase 3 PR C readies the main `u-boot.bin` for Design A and gives `phase3-ram-linux` two RAM-only hooks to test the Design A pipeline and the Linux side of PR #14 on the USB test unit. It adds no build variant, writes no NAND and keeps every read-only layer of section 5.2.

**Main build.**
- **I2C4 and Vol+.** The defconfig enables `CLK`, `DM_I2C` and `SYS_I2C_MTK`. `CLK` is needed because `mtk_i2c_of_to_plat()` fails without clock handles; it also makes `serial_mtk` take its rate from `clk26m` (26 MHz) instead of `clock-frequency` (the same 26 MHz). `mt8519-cannoli.dts` carries the `univpll3_d4` stand-in and the `i2c4` clocks that Phase 2 added (section 3.8), and `mt8519-cannoli-phase2.dts` now only includes `mt8519-cannoli-usb.dts`. `ram-bringup` inherits all of it; `phase1-usb` turns `DM_I2C` and `SYS_I2C_MTK` off again (section 3.7).
- **The clock guard runs before every Vol+ read.** `od_i2c4_clocks_on()`, `od_i2c_pwr_ungated()`, `od_univpll_con1()` and `od_i2c4_main_gate()` moved from `diag.c` to `cannoli.c`, the register addresses and `OD_I2C4_SRC_HZ` to `cannoli.h`, and `opendot_diag.c` (with `od_mtk_pll_hz()` and `od_i2c_pwr_hz()`) is now built into every variant. `od_read_key()` checks the four conditions of section 3.8 first; when any gate is closed or `i2c_pwr_sel` is not 124.8 MHz, it logs `OpenDot: I2C4 clocks off, Vol+ released` and returns released without touching the controller. The telemetry stages `k`/`K`, `p`/`P` and `x`/`X` were written only in the USB builds until section 3.11 put the RAM telemetry into every build. `board_late_init()` reads Vol+ only below EL3: at EL3 (`ram-bringup`, and the main build when BL2 starts it over USB) E0 discards the key anyway, so I2C4 is not touched there.
- **No zero-length probe.** `od_read_key()` used `i2c_get_chip_for_busnum()`, which calls `i2c_probe_chip()` and sends the zero-length message that reset the SoC in Phase 2 Run 2 (section 3.8). It now takes the bus with `uclass_get_device_by_seq()` and the CPLD with `i2c_get_chip()`, as `opendot-volplus` does, so the only transfers are the one-byte register reads of `0xF0`.
- **Patch `0011`.** `mtk_i2c_transfer()` returns `-EOPNOTSUPP` for any message with `len == 0`, before it enables the clocks and before the controller or AP_DMA is set up, as Linux's `i2c-mt65xx` does with `I2C_AQ_NO_ZERO_LEN`. Upstream otherwise reaches `flush_cache(0, 0)` for the `buf = NULL` probe of `i2c_probe_chip()`, and `dc civac` on the unmapped address 0 faults. `dm_i2c_probe()` and `i2c_get_chip_for_busnum()` therefore fail on I2C4 instead of resetting the SoC.
- **Linux boot state nodes.** PR #14 ships `reboot-mode-opendot` and `bootstate` under `&watchdog` with `status = "disabled"`. `ft_board_setup()` now calls `od_enable_watchdog_children()` before it writes `/chosen/opendot,*`: it looks up `/soc/watchdog@10007000/reboot-mode-opendot` and `/soc/watchdog@10007000/bootstate` with `fdt_path_offset()`, skips a node that is absent (`-FDT_ERR_NOTFOUND`, an older DTB) with the log line `OpenDot: <path> absent`, sets a present one to `okay` with `fdt_status_okay()`, and returns any other libfdt error, which makes `bootm` fail as any other fixup error does. In the main build it runs only when Design A has chosen a slot (`od_boot_ready`), so the nodes and the `/chosen` properties always come together.

**`opendot_ab.c`.** Rule M1 fires on `OD_STATE` `0xC1` (`OD_STATE_ORDERLY_BOOTLOADER`) alone, whatever [3:0] holds. Only Linux `reboot bootloader` writes `0xC1`: PR #14's `reboot-mode-opendot` has `mode-bootloader = <0xc100>`, while every other listed mode but `try-a` and `try-b` writes `0xC0` (section 5.4). [3:0] cannot tell the two apart: echo64's `reboot-mode` writes 3 there on `reboot bootloader`, but BL2 leaves 3 there on the USB download path, after a power-on too (Phase 1 Run 2, Phase 2 Run 1, Phase 3 Run 1), and may do so on a NAND boot too. A rule on [3:0] would therefore have sent a plain `reboot` (`0xC0`), or a crash, to `MANUAL` and kept F1 and F2 from ever running. Like `0xC0`, `0xC1` is a clean end in E6 (`fc = 0`), since `od_state_parse()` accepts only `0xA1`..`0xA4` and `0xB1`..`0xB4`. With any other `OD_STATE`, M1 does not fire, and the decision goes on to M2, T1, F1, F2 and N1 (section 5.5). [3:0] is still cleared on every boot (E4). The exhaustive host test checks both directions over every `NONRST_REG2` state: `0xC1` is always `MANUAL` with `fc = 0`, `0xC0` without Vol+ never is, with any [3:0].

**`phase3-ram-linux` hooks.** Only with `MT8519_EL3_LINUX` and `OD_DIAG`; the handler table entries are compiled out of every other build, and `gate_no_el3` checks that their names are absent.

| Command | Action | Response |
|---|---|---|
| `oem board:ab-dryrun` | attach `ubi0` read-only if needed (`ro_mode` 1, else `err=ubi <errno>`); like `getvar opendot-ubi-info` and `oem board:ubi-attach`, that implicitly runs `nand-probe` and `ubi-attach` first when they have not run in this boot, so the `0xB0` rule of section 3.8 (rule 9) applies to every boot that runs `ab-dryrun`. Then run the Design A pipeline of section 5.5 without its writes: read `cache` LEB 0 and 1 with `od_read_record()`, `NONRST_REG2`, and Vol+ with the guarded `od_read_key()`; call `od_decide()` with `el = 2` (so E0 does not stop it at EL3) and the live `NONRST_REG2` (so BL2's 3 in [3:0] with an `OD_STATE` other than `0xC1` is checked live not to give `MANUAL`: rule M1 above); then read `boot_<slot>` into the `loadaddr` window and check it with `od_fit_select()` (`od_load_slot()`). No `NONRST_REG2` write, no `od_load_failed()` retry, no `bootm`, no NAND write. Stages `d` and `D` bracket it | `slot=<a or b> act=<BOOT, MANUAL, BOTH, STOP or DIAG> rec=<seq or none> fc=<0..15> fit=<ok or err:<errno>>`, at most 59 characters; also kept in `getvar opendot-ab`, which `ab-dryrun` clears on entry, so a failed run leaves `-` and not an older verdict |
| `oem board:ab-chosen <a or b> <0..15>`, `oem board:ab-chosen off` | keep a slot and a fail count in RAM (reset by any reboot); while set, `ft_board_setup()` also writes `/chosen/opendot,slot` (`"a"` or `"b"`) and `/chosen/opendot,fail-count` (one big-endian u32) into the kernel DT of `fastboot boot`. `off`, the default, injects nothing. Anything else, including a count above 15, fails with `err=usage -22` | `chosen=<a or b> fc=<n>` or `chosen=off` |
| `getvar opendot-ab` | the verdict of the last `ab-dryrun`, or `-` when there was none or it failed | — |

- In `phase3-ram-linux`, `ft_board_setup()` always runs `od_enable_watchdog_children()` on `fastboot boot`, so a kernel with PR #14's DTB probes `reboot-mode-opendot` and `opendot-bootstate`; with `ab-chosen` set it then adds the two properties. `OF_BOARD_SETUP` comes from the defconfig, so the `.config` difference to `phase2-ro-ubi` stays the eight lines of section 3.9.
- `ab-dryrun` loads up to `0xd0b000` B at `0x48200000`, the window of `opendot-ubi-fit`, and therefore drops that cache. On a stock Fire OS unit the expected verdict is `slot=a act=BOOT rec=none fc=0`, with `NONRST_REG2` `0x00000003` read as a normal boot, not `MANUAL`; `fit=` then reports whether the stock `boot_a` FIT passes the hash rule of E9. Since `od_fit_select()` E9 also checks addresses, sizes and formats and uses the kernel and fdt windows `0x40200000` and `0x46000000` for it, so a stock FIT that loads elsewhere reads as an error there; the `fit=ok` recorded below is from before that.
- The formatter `od_fmt_ab()`, the parser `od_parse_ab_chosen()` and `od_fmt_ab_chosen()` are in `opendot_diag.c`. `tests/test_opendot_diag.c` now links `opendot_ab.c` too and checks the worst-case length, the stock verdict, `reboot bootloader` (`0x0000C103` and `0x0000C100` → `MANUAL`), a plain `reboot` with BL2's 3 in [3:0] (`0x0000C003` → `BOOT`), BL2's 3 in [3:0] after an abnormal end (`0x0003A203` → fallback to B, `0x0005A203` → `BOTH`), and every accepted and rejected `ab-chosen` argument.

**Bench order** (RAM only, USB test unit, loader armed before each step that can reset; never on `echo1`):
1. `oem board:ab-dryrun`, then `getvar opendot-ab` and `opendot-oem`; with Vol+ released, then held for under and over 5 s. `ab-dryrun` probes the NAND, so this session ends with a full power cut (section 3.8, rule 9): no `fastboot reboot`, no `fastboot boot` and no warm reset after it.
2. In a fresh RAM U-Boot session after that power cut, which does not run `ab-dryrun` (nor `nand-probe`, `ubi-attach` or any other command that probes the NAND): `fastboot boot` of a FIT with PR #14's `mt8519-amazon-cannoli-ro.dtb` and a kernel with `CONFIG_OPENDOT_BOOTSTATE=y`, packed by `make-ram-linux-fit.sh` with its overlay `/init` (section 3.9). Stage 1's own `/init` would try to mount Fire OS `system_a` as SquashFS and fail. With `ab-chosen off`: in Linux, `/sys/firmware/devicetree/base/soc/watchdog@10007000/reboot-mode-opendot/status` and `bootstate/status` read `okay`, `opendot-bootstate` is bound and `/chosen/opendot,slot` is absent.
3. In the same session as step 2, again with `ab-chosen a 3`: `/chosen/opendot,slot` is `a` and `opendot,fail-count` is 3; then `reboot` from Linux, and `opendot-nonrst-now` in the next RAM U-Boot shows `OD_STATE` `0xC0`; then once more with `reboot bootloader`, and it shows `0xC1`.

**Gates.**
- `gate_main` (main build): `CLK`, `DM_I2C`, `SYS_I2C_MTK` and `OF_BOARD_SETUP` are `y`, `CMD_I2C`, `USB_FUNCTION_FASTBOOT` and `FASTBOOT_OEM_BOARD` are not; the I2C4 DT checks of section 3.8 (now `gate_i2c4_dtb`, shared with Phases 2 and 3: `univpll3_d4` at the `OD_I2C4_SRC_HZ` of `cannoli.h`); `_u_boot_list_2_driver_2_mtk_i2c` is linked; `u-boot.bin` contains `OpenDot: I2C4 clocks off, Vol+ released`, both watchdog child paths and `opendot,fail-count`. With `CONFIG_LTO`, `od_i2c4_clocks_on()` may be inlined, so the guard is proven by its log string, not by its symbol.
- `gate_phase1`: `DM_I2C` and `SYS_I2C_MTK` are not `y`.
- `gate_no_el3` (main, `ram-bringup`, `phase1-usb`, `phase2-ro-ubi`): none of `ab-dryrun`, `ab-chosen` and `opendot-ab` is in `u-boot.bin`.
- `gate_phase3`: `OF_BOARD_SETUP` is `y`; `ab-dryrun`, `ab-chosen`, `opendot-ab`, `chosen=off`, the stage `ab-dryrun-done` and both watchdog child paths are in `u-boot.bin`; the `.config` difference to `phase2-ro-ubi` is unchanged.
- The host tests: `test_opendot_ab` (now 1,689,418,501 checks) and `test_opendot_diag`, both also clean under ASan and UBSan.

**Bench Run 1, 2026-12-18 [P].** RAM only, on the USB test unit, never on `echo1`; no NAND write. Two sessions, each ended by a power cut.

*Step 1.* `u-boot-phase3-ram-linux.bin` from commit `e2abd4a` (429,336 B), started from cold power-on through BL2's USB download path.
- **Baseline.** `opendot-build` `phase3-ram-linux 2026.10`, `opendot-el` 3, `opendot-relocaddr` `0x5ff7b000`, `opendot-nonrst-now` `0x00000000 0x00000000 0x00000003`.
- **Patch `0011` [P].** `getvar opendot-i2c4-scan` answered `none` in 0.001 s, with no crash and no reset: the same fastboot device answered `opendot-build` right after. `opendot-volplus` then read `reg=0x1e volup=0 voldown=0`, both buttons released.
- **`ab-dryrun` [P].** `oem board:ab-dryrun` answered `OKAY` in 1.711 s; `opendot-oem` and `getvar opendot-ab` both read `slot=a act=BOOT rec=none fc=0 fit=ok`, the stock verdict expected above. `NONRST_REG2` `0x00000003` (`OD_STATE` `0x00`, BL2's 3 in [3:0]) was read as a normal boot, not `MANUAL`, and the stock `boot_a` FIT passed the hash rule of E9. `opendot-ubi-info` read `ro=1 vols=18 pebs=2027 bad=0 leb=258048 minio=4096`, and `opendot-nonrst-now` was still `0x00000000 0x00000000 0x00000003`: no `NONRST_REG2` write.
- **`ab-chosen` [P].** `oem board:ab-chosen c 0` failed with `err=usage -22`; `oem board:ab-chosen off` answered `chosen=off`.
- `ab-dryrun` had probed the NAND, so the session ended with a power cut (section 3.8, rule 9).

*Steps 2 and 3.* A fresh RAM session after that power cut, with the same U-Boot, which probed no NAND before its warm resets (no `ab-dryrun`, `nand-probe` or `ubi-attach` until the last step of Run B). The FIT, packed by `make-ram-linux-fit.sh` with its overlay `/init`, held PR #14's Linux 6.12 `cannoli-612-Image` (commit `1d9ab18`, `CONFIG_OPENDOT_BOOTSTATE=y`) and `mt8519-amazon-cannoli-ro.dtb`. The runs differ from the bench order above: a fail count of 12 on slot `b` instead of 3 on `a`, and `sysrq b` instead of `reboot bootloader`, so that the fail-count clear and an abnormal end show in the register.
- **Run A:** `oem board:nonrst-set 0x12345678 0xab5c` (`NONRST_REG2` `0xab5c0003`, [19:16] = 12), `oem board:ab-chosen b 12`, `fastboot boot`.
  - **`fdt_status_okay()` [P].** `/sys/firmware/devicetree/base/soc/watchdog@10007000/bootstate/status` and `reboot-mode-opendot/status` read `okay`.
  - **`/chosen` [P].** `opendot,slot` is `b` and `opendot,fail-count` is `00 00 00 0c`, 12 as one big-endian u32.
  - **Drivers [P].** `opendot-bootstate` is bound to `10007000.watchdog:bootstate`, which has `clear_fail_count` (`--w-------`); the driver's directory has no `bind` or `unbind`, as `.suppress_bind_attrs = true` intends. `syscon-reboot-mode` is bound to both `10007000.watchdog:reboot-mode` and `10007000.watchdog:reboot-mode-opendot`.
  - **`clear_fail_count` [P].** Writing `0` or `foo` fails with `Invalid argument` (shell `rc=1`); writing `1` succeeds (`rc=0`).
  - **Abnormal end [P].** After `echo b > /proc/sysrq-trigger`, the next RAM U-Boot (`opendot-boot` 2, `WDT_STA` 0, `prev-trail` `ilcgsb`, `prev-stage` `linux`) read `NONRST_REG` `0x12345678` and `NONRST_REG2` `0xab500003`: `clear_fail_count` had cleared [19:16] from 12 to 0, [31:20] (`0xab5`) was kept, and [15:8] stayed `0x00`, so an abnormal reset writes no `0xC0`.
  - **Bench observation.** The first attempt at Run A hung after the `sysrq b` catch: the loader's handshake, upload and `D5` jump were accepted, but no fastboot device appeared, the host kept a stale Preloader USB device, and no watchdog reset came within 90 s. A power cut recovered the unit and lost that attempt's register reading. The same run repeated from cold power-on succeeded, with fastboot back 7 s after `sysrq b`; the readings above are from it. This is one hang in three warm catches of the session (two after `sysrq b`, one after `reboot -f`); the cause is not known.
- **Run B:** the warm boot after Run A, in the same session: `oem board:nonrst-set 0x12345678 0xab5d` (`NONRST_REG2` `0xab5d0003`, [19:16] = 13), `ab-chosen` left `off`, `fastboot boot`; `clear_fail_count` not written.
  - In Linux, `/chosen/opendot,slot` is absent, as `ab-chosen off` intends.
  - **Orderly end [P].** After `reboot -f`, U-Boot (`opendot-boot` 3, `WDT_STA` 0) read `NONRST_REG` `0x12345678` and `NONRST_REG2` `0xab5dc003`: `reboot-mode-opendot` wrote `0xC0` into [15:8] and kept [31:16] (`0xab5d`); BL2 again left 3 in [3:0].
  - **`ab-dryrun` on that state [P].** `oem board:ab-dryrun` (`OKAY` in 1.713 s) read `slot=a act=BOOT rec=none fc=0 fit=ok`: `OD_STATE` `0xC0` is a clean end (E6), so the fail count of 13 became 0, and [3:0] = 3 with `OD_STATE` `0xC0` did not give `MANUAL` (M1). `NONRST_REG2` was unchanged after it.
  - **Restore.** `oem board:nonrst-set 0 0`, which writes only `NONRST_REG` and [31:16] and so left `0x0000c003`, then a power cut, which also ends the boot that ran `ab-dryrun` (rule 9).

**Not tested on this RAM-only path.**
- `mode-bootloader = <0xc100>` and the `0xC1` path of M1: BusyBox `reboot` passes no `LINUX_REBOOT_CMD_RESTART2` string, so `reboot bootloader` was not run; it stays covered by the host tests.
- Vol+ and Vol− held (Q10), and `ab-dryrun` with Vol+ held under and over 5 s.
- Every NAND write: the `cache` LEB 0/1 claim, OpenDot FITs in `boot_a`/`boot_b` and U-Boot in `uboot_a`/`uboot_b`, each behind `risk-reviewer` and Jakub's explicit approval (the Phase 3 row of section 7.2).

### 3.11 Phase 4b pre-NAND hardening (PR #17)

PR #17 answers the U-Boot findings of the two independent Phase 4b risk reviews before the first NAND write on the USB test unit. It writes no NAND, keeps every read-only layer of section 5.2 and `gate_no_el3` on `main`, `ram-bringup`, `phase1-usb` and `phase2-ro-ubi`, and leaves the `.config` difference between `phase2-ro-ubi` and `phase3-ram-linux` at the eight lines of section 3.9.

**No serial abort in the main build.** The Echo Dot 5 has no UART wired, and UART0 RX may float [A], exactly as on the USB test unit (section 3.7). With `BOOTDELAY=0` and no key, one stray byte would have stopped autoboot and left the main U-Boot at a silent prompt that keeps feeding the watchdog (`WATCHDOG_AUTOSTART`), so neither Design A's fallback nor the watchdog would ever act. The defconfig now has `BOOTDELAY=-2`, `AUTOBOOT_KEYED=y` and `# CONFIG_AUTOBOOT_KEYED_CTRLC is not set`, the settings Phases 1 to 3 run with: `bootcmd` runs at once without reading the console. `AUTOBOOT_DELAY_STR` and `AUTOBOOT_STOP_STR` stay empty, and `AUTOBOOT_ENCRYPTION` and `AUTOBOOT_MENU_SHOW` stay off. The USB fragments keep their own copies of the three lines, so the fragment line check stays as it is. `ram-bringup` inherits them; it sets no `bootcmd`, so it still reaches its prompt. When Design A picks MANUAL or BOTH_FAILING, `board_late_init()` still sets `bootdelay` to 30 (section 5.5), but with `AUTOBOOT_KEYED` and no `bootdelaykey` or `bootstopkey` nothing on the console can stop it: the board waits 30 s, feeding the watchdog, then boots the chosen slot. A UART prompt stays the job of `fragments/dev.config`, which for that must also carry `# CONFIG_AUTOBOOT_KEYED is not set` or set `CONFIG_AUTOBOOT_STOP_STR`; `BOOTDELAY=2` alone stays unstoppable under the keyed autoboot (section 3.2).

**`bootm` failure resets.** PR #17 made Design A's `bootcmd` `bootm ${loadaddr}; reset`; since `opendot_boot` it is `opendot_boot; reset` (`OD_BOOTCMD` in `cannoli.c`, [fit-signatures.md, section 1.1](fit-signatures.md#11-one-configuration-from-e9-to-bootm)). If `bootm` returns, for example on a decompression error after E9 accepted the FIT, U-Boot resets through the watchdog `sysreset` instead of stopping at a prompt. The slot's `OD_STATE` is then still the boot-in-progress value `board_late_init()` wrote, so the next boot counts it as an abnormal end and Design A falls back (section 5.5). STOP (nothing loadable) and DIAGNOSTICS wait 30 s at the prompt and then reset too, so that a loader on trial cannot keep the unit from [falling back](uboot-wifi-ota.md).

**RAM telemetry in every build.** `telemetry.o` is now built into every variant. `od_telemetry_init()`, `od_telemetry_stage()` and `board_prep_linux()` sit outside the `USB_FUNCTION_FASTBOOT` block, so they link in `main` and `ram-bringup` too. `od_telemetry_init()` runs in `board_init()` everywhere, and `od_stage()` in `cannoli.c` always writes the record at `0x444f0100` (`gate_telemetry` now also runs on `main` and `ram-bringup`). Only the USB parts stay behind `USB_FUNCTION_FASTBOOT`: the `fastboot.*` variables of `od_telemetry_late()`, the USB register snapshots, `g_dnl_bind_fixup()` and the `opendot_telem` command. `board_prep_linux()` (stage `b`) moved out of that block. The `build` line reads `main 2026.10` or `ram-bringup 2026.10`; neither build carries a `serial#` or a USB identity. Below EL3, the main build's Design A path writes:

| Mark | Stage | Where |
|---|---|---|
| `i` | `init` | `board_init()` |
| `l` | `late` | start of `board_late_init()` |
| `k`/`K`, `p`/`P`, `x`/`X` | the I2C4 clock guard and CPLD probe | `od_read_key()` (section 3.10) |
| `n`, then `N` or `M` | `nand-probe`, then `nand-ok` (`N`) or `nand-failed` (`M`) | around `od_mtd_probe()` |
| `u`, then `U` or `A` | `ubi-attach`, then `ubi-ok` (`U`) or `ubi-failed` (`A`) | around `od_ubi_attach()` |
| `d` | `decide` | after `od_decide()` |
| `r`, then `R` or `F` | `slot-load`, then `slot-ok` (`R`) or `slot-failed` (`F`) | around each `od_load_slot()` |
| `h`, then `H` | `bootm`, then `bootm-returned` (`H`) only if `bootm` came back | `opendot_boot`, around `bootm_run()` |
| `b` | `linux` | `board_prep_linux()`, after the DT fixups |

The record sits in `minidump@444f0000`, which BL2 does not clear on a warm reset. When a NAND boot of `uboot_a` fails before Linux and BL2's USB window then catches the unit, the RAM U-Boot reports that boot's trail and last stage as `getvar opendot-prev-trail` and `opendot-prev-stage`, with no UART. Each failure has its own mark, used nowhere else in any build, so `prev-trail` alone tells a failed NAND probe (`nM`), a failed UBI attach (`nNuA`) and a failed slot load (`rF`, once per slot tried) apart. `ab-dryrun` and the Phase 2 diagnostics keep their own stages; the USB builds' trails do not change.

**`/chosen/opendot,el` and `opendot,cntfrq`.** `od_telemetry_init()` in `board_init()` keeps `current_el()` and `CNTFRQ_EL0` (`get_tbclk()`, an `mrs` of the register), the values its `el` and `cntfrq` lines record; `cannoli.c` reads them through `od_telemetry_el()` and `od_telemetry_cntfrq()`, and `ft_board_setup()` writes them as `/chosen/opendot,el` and `/chosen/opendot,cntfrq` (one big-endian u32 each), right after `od_enable_watchdog_children()`. In the main build that happens whenever Design A has chosen a slot; in `phase3-ram-linux`, on every `fastboot boot`. Linux shows both under `/sys/firmware/devicetree/base/chosen/`, whatever its kernel patches, so the first NAND boot answers Q8 for that path: the EL U-Boot runs at (EL2 behind BL31 is expected) and the `CNTFRQ_EL0` BL31 left. On the USB RAM path they should read 3 and 13 MHz, the value U-Boot itself writes at EL3.

**Patch `0012`.** Section 2.2: on the M70A parts, `mtk-snand` now clears the Continuous Read bit instead of setting it.

**`make-ram-linux-fit.sh`.** Two optional flags; without them the overlay has only `/init`, which logs `no deadman, the watchdog is fed until a reset`.
- `--deadman SECONDS` (0 means off; otherwise 30 to 86400, a whole number without a leading zero; the length is checked before any arithmetic, so a huge number cannot abort `dash`): the overlay `/init` starts a background timer right after `log up`, which sleeps that long and then runs `echo b > /proc/sysrq-trigger` unless `/keepalive` exists. A headless boot whose USB gadget never comes up thus resets into BL2's USB window instead of hanging. The sysrq reset is a shell builtin and skips the reboot notifiers, as stage 1 does on a failure (section 5.5): `reboot -f` would run `reboot-mode-opendot`, which writes `0xC0` and would erase the abnormal-boot evidence Design A reads from `OD_STATE`. The flag sits on the initramfs root, so the timer needs no `mkdir`, `touch` or `/tmp`. It logs `deadman <n> s, run ': > /keepalive' to stay` and, when it fires, `deadman reset`; it ends the watchdog loop just before the sysrq, so if sysrq `b` does nothing the hardware watchdog still resets the board; the operator disarms it from the `ttyGS0` shell with `: > /keepalive`.
- `--extra-bin HOST_PATH:/GUEST/PATH`, repeatable: adds a regular file to the overlay cpio as mode `0100755`, after `/init`, with a `040755` entry for each parent directory not yet in the archive, inode numbers in order and `mtime` 0, so the archive stays reproducible. The guest path must be absolute, use only `A-Za-z0-9._+-/`, and contain no `.` or `..` component, no `//` and no trailing `/`; `/init` and anything under `/init/` are refused, and so are a guest path given twice and two guest paths where one is a directory of the other (`/usr/sbin` and `/usr/sbin/x`, in either order). The host path is split at the last `:`. This is how a RAM flasher FIT carries Buildroot's `/usr/sbin/ubiupdatevol`.
- `--extra-bin` follows stage 1's library contract (`buildroot/board/cannoli/stage1/assemble.sh`): stage 1 ships only `/lib/ld-musl-aarch64.so.1` and `/lib/libc.so` (a link to it), and its `needs_only_libc` lets a binary need nothing but `libc.so`. A host file that starts with the ELF magic is checked with the first of `readelf`, `aarch64-linux-gnu-readelf` and `llvm-readelf` found (none found is an error): it is taken when it has no `PT_INTERP` and no `DT_NEEDED` (static), or when its `PT_INTERP` is `/lib/ld-musl-aarch64.so.1` and its only `DT_NEEDED` is `libc.so`, as Buildroot's `ubiupdatevol` has; any other interpreter or library is refused. A file that is not ELF, such as a `#!/bin/sh` script, is taken as it is.

**Gates.**
- `gate_main` adds: `GZIP`, `FIT`, `SHA256`, `CMD_BOOTM` and `CMD_BOOTI` are `y`; `CONFIG_BOOTDELAY=-2`, `CONFIG_AUTOBOOT_KEYED=y`, `# CONFIG_AUTOBOOT_KEYED_CTRLC is not set`, `CONFIG_AUTOBOOT_STOP_STR=""`, `CONFIG_AUTOBOOT_DELAY_STR=""`, `CONFIG_SYS_BOOTM_LEN=0x8000000`, `CONFIG_SYS_BOOT_RAMDISK_HIGH=y` and `# CONFIG_PANIC_HANG is not set` are lines of `.config`; `AUTOBOOT_KEYED_CTRLC`, `AUTOBOOT_ENCRYPTION`, `AUTOBOOT_MENU_SHOW` and `USE_BOOTCOMMAND` are not set at all, so only Design A sets `bootcmd`; `fdtget -l` lists the control DTB's root into a file first, so a missing or corrupt DTB fails the gate, and that list has no `signature` node; `u-boot.bin` contains `opendot,el`, `opendot,cntfrq`, `opendot-telemetry 1`, `opendot_boot; reset` and `OpenDot: bootm loaded verified `, and none of `bootm ${loadaddr}`, `opendot-phase1`, `opendot-phase2`, `opendot-phase3` and `opendot_telem`. `FIT_SIGNATURE` stays `y` (section 3.9): with no `/signature` node, `fit_config_verify()` requires no key, and `od_fit_select()` already requires a hash on every image before `bootm` runs. `gate_telemetry` runs on `main` and `ram-bringup` too.
- `gate_phase3` adds `opendot,el` and `opendot,cntfrq` to its strings, and lists the control DTB's root into a file before it looks for `signature`, as `gate_main` does.
- `gate_ram_linux_fit` adds: the plain FIT's overlay has no `keepalive`, `sysrq-trigger`, `reboot -f` or `ubiupdatevol`; two runs with `--deadman 300 --extra-bin <file>:/usr/sbin/ubiupdatevol` give identical FITs; `dumpimage` extracts the ramdisk, whose `/init` has `sleep 300`, the `/keepalive` test, `echo b > /proc/sysrq-trigger` and the `: > /keepalive` hint, and none of `reboot -f`, `/tmp/keepalive`, `mkdir -p /tmp` and `touch`, and whose cpio has the `newc` entries `usr` and `usr/sbin` (`040755`) and `usr/sbin/ubiupdatevol` (`0100755`, the file's size and content); a static ELF and a musl ELF needing only `libc.so`, both built with `${CROSS_COMPILE}gcc -nostdlib`, are taken; `--deadman 1x`, `-1`, `030`, `1`, `29`, `86401` and `999999999999999999999`, the guest paths `usr/sbin/x`, `/usr/../x`, `/init`, `/init/x` and `/usr/sbin/`, a guest path given twice, `/usr/sbin` with `/usr/sbin/x` in either order, a missing host file, a musl ELF that also needs `libz.so`, an ELF with the glibc interpreter and the host's own `mkimage` are refused.

**To check on the bench** (RAM only, USB test unit, before the first NAND write): that reads still decode with Continuous Read cleared (`nand-probe`, `ubi-attach`, `opendot-ubi-sha1` of `boot_a`); that BROM and BL2 still read NAND after a warm reset that leaves the Micron's Continuous Read bit at 0, as patch `0012` now does in every NAND probe of the main U-Boot (Phase 3 T3 already suggests they do, since Linux's `micron.c` had cleared the bit before its `reboot -f`); that `fastboot boot` of a FIT shows `/chosen/opendot,el` 3 and `opendot,cntfrq` 13000000 in Linux; and that a `--deadman` FIT left alone resets into BL2's USB window with the trail of the RAM U-Boot intact, while `: > /keepalive` on `ttyGS0` keeps it up.

**Bench run, 2026-12-18 [P].** RAM only, on the USB test unit, never on `echo1`; no NAND write. `u-boot-phase3-ram-linux.bin` from commit `096deb0`, started from cold power-on through BL2's USB download path, then PR #14's Linux 6.12 RO FIT packed by `make-ram-linux-fit.sh --deadman 180` with `--extra-bin` for `/usr/sbin/ubiupdatevol` and `/usr/sbin/ubinfo`.
- **Cold baseline [P].** `opendot-build` `phase3-ram-linux 2026.10`, `opendot-el` 3, `opendot-cntfrq` 13000000, `opendot-nonrst-now` `0x00000000 0x00000000 0x00000003`, `opendot-prev-stage` and `opendot-prev-trail` `-`.
- **Patch `0012` [P].** With Continuous Read cleared on the Micron (`0xB0`, CR = 0), `oem board:nand-probe` read `SPI-NAND: MT29F4G01ABBFD (512MB)`, `oem board:ubi-attach` read `ro=1 vols=18 pebs=2027 bad=0 leb=258048 minio=4096`, and `oem board:ab-dryrun` read `slot=a act=BOOT rec=none fc=0 fit=ok`, so the stock `boot_a` FIT still passed the hash rule of E9. Every read succeeded; no ECC failure surfaced.
- **Linux [P].** `fastboot stage` of the FIT, then `fastboot boot`, started `6.12.120-echo64`.
  - The overlay `/init` logged `deadman 180 s, run ': > /keepalive' to stay`, and `: > /keepalive` on `ttyGS0` succeeded. The session ended with a manual `sysrq b` at about 95 s of uptime, before the 180 s timer was due, so neither the disarm nor a deadman reset was observed in this run.
  - `/sys/firmware/devicetree/base/chosen/opendot,el` is `00 00 00 03` (3) and `opendot,cntfrq` is `00 c6 5d 40` (13,000,000 Hz), the values U-Boot reported; `/chosen/opendot,slot` is absent, as without `ab-chosen`.
  - `/usr/sbin/ubiupdatevol --version` and `/usr/sbin/ubinfo --version` both print `(mtd-utils) 2.2.1`: Buildroot's binaries run against stage 1's musl `libc.so`, as the `--extra-bin` library check intends.
  - `/sys/class/mtd/mtd0..mtd7/flags` are all `0x0` (no `MTD_WRITEABLE`). `ubiattach -m 7 -d 0` logged `MTD device 7 is write-protected, attach in read-only mode` and attached 2027 good PEBs, 0 bad, 0 corrupted, with a maximum erase counter of 3; `ubinfo -a` listed 17 user volumes, all `State: OK`.
- **Warm reset [P].** `echo b > /proc/sysrq-trigger` from that shell; the loader caught BL2's USB window again in about 8 s. BROM therefore still loaded BL2 from NAND after the Continuous Read bit had been left at 0. The next RAM U-Boot read `opendot-wdt-sta` 0, `opendot-nonrst-now` `0x00000000 0x00000000 0x00000003` (an abnormal end writes no `0xC0`), `opendot-prev-stage` `linux`, `opendot-prev-trail` `ilcgnNuUdkKpPxXDdkKpPxXDb` and `opendot-pstore` `sig=0x43474244 start=18340 size=18340`. A second `nand-probe`, `ubi-attach` and `ab-dryrun` gave the same answers as the cold boot.

**Left for the first Phase 4b NAND boot.** `/chosen/opendot,el` reads 2 behind BL31 (Q8); Linux sees four CPUs (`nproc` 4; the RAM path brings up one); PSCI `SYSTEM_RESET` resets the board (Q9); and the main `u-boot.bin` leaves its Design A trail in the telemetry record at `0x444f0100` on a real NAND boot. A `--deadman` FIT left alone until its timer fires is also still to be seen. **Outcome (section 3.12):** the first three [P] on 2026-12-18; Q9 and the deadman timer stay open.

### 3.12 Phase 4b first NAND writes and cold NAND boot

Both runs on 2026-12-18, on the USB test unit only, never on `echo1`. Every NAND write was made by Linux (section 7.1): a RAM flasher FIT started by `fastboot boot` from the RAM U-Boot (`phase3-ram-linux`), in which only `mtd7` (`ubi0`) carries `MTD_WRITEABLE` (`/sys/class/mtd/mtd0..mtd6/flags` `0x0`, `mtd7` `0x400`). Each `ubiupdatevol` ran behind a one-line shell gate that aborts unless the MTD flags are exactly that, the image's SHA-256 is the expected one, and `ubinfo` shows the expected volume name and size (for `uboot_a` also that the volume still holds the backed-up stock image). Every RAM U-Boot readback followed a cold power cut.

**Drill B: write and full stock restore of `boot_a` [P].** A rehearsal of the Phase 4b write path on `boot_a` (`ubi0_7`, 53 LEBs, 13,676,544 B) alone; `uboot_a` was not touched.
- **Before.** `ubiattach -m 7 -d 0` attached 2027 LEBs; `boot_a` held the backed-up stock image, SHA-256 `ae0d3ba1bff2e6993d1df18da5b175c1578afa0759d0fddc01511561d7f9abf3` over the whole volume.
- **Write [P].** PR #14's Linux 6.12 RO FIT (5,715,824 B, SHA-256 `469cd55f1006484bd2afda53b1ea060331fd78d0751856b11e524473e3cfe1f8`) through `ubiupdatevol /dev/ubi0_7`: gate passed, `rc=0`.
- **Linux readback [P].** The first 5,715,824 B of `/dev/ubi0_7` hash to `469cd55f…`; the whole 53-LEB volume (13,676,544 B, the rest of each LEB reading as erased) to `f390c4b3d2b2b668836490230e61e9b7d8344fbd4083f7b39a3731b6654cf643`; `ubinfo` `State: OK`, `data_bytes` 13676544, `corrupted` 0, `upd_marker` 0.
- **U-Boot readback [P].** After a cold power cut, the RAM U-Boot's `mtk-snand` attached `ubi0` read-only (`ro=1 vols=18 pebs=2027 bad=0`) and read `opendot-ubi-sha1:boot_a` `f390c4b3d2b2b668836490230e61e9b7` and `opendot-ubi-sha2:boot_a` `d8344fbd4083f7b39a3731b6654cf643`, the Linux digest; `opendot-ubi-fit:boot_a` `size=5715824 images=3` (`kernel-1,fdt-1,ramdisk-1`); `ab-dryrun` `slot=a act=BOOT rec=none fc=0 fit=ok`.
- **Restore [P].** The backed-up stock `boot_a` (13,676,544 B, `ae0d3ba1…`) through the same gated `ubiupdatevol`, `rc=0`. Linux read the whole volume back as `ae0d3ba1…`, `State: OK`, `corrupted` 0, `upd_marker` 0. After another cold power cut the RAM U-Boot read `sha1`/`sha2` `ae0d3ba1bff2e6993d1df18da5b175c1` / `578afa0759d0fddc01511561d7f9abf3`, the stock FIT again (`FIT BootImage for Cannoli`, 7 images), and `ab-dryrun` `slot=a act=BOOT rec=none fc=0 fit=ok`.
- **Errors.** None surfaced. Every attach, in Linux and in U-Boot, reported 2027 good PEBs, 0 bad and 0 corrupted, and Linux's `dmesg` had no UBI, ECC, bitflip or MTD error (its only error lines are the two `mtk-msdc` SDIO probes of every boot). U-Boot's log ring covers only `ubi-attach`, so it shows no read-path counters; the byte-exact SHA-256 matches in both drivers rule out an uncorrected read error.

**Phase 4b: first autonomous cold NAND boot [P].** The main `u-boot.bin` (U-Boot `v2026.10`, PR #17 at `096deb0`) in `uboot_a`, started by BL2 from NAND with no USB loader.
- **Flash [P].** `boot_a` first: the same RO FIT, gated as in Drill B, read back in Linux as `469cd55f…` (first 5,715,824 B) and `f390c4b3…` (whole volume), `State: OK`, `corrupted` 0, `upd_marker` 0. Then `uboot_a` (`ubi0_0`, 4 LEBs): the `pack-uboot-fit.sh` FIT (`anti-rollback-version = 2`, the stock value, section 3.5) zero-padded to exactly 4 LEBs (1,032,192 B), SHA-256 `0386851fb455cfcaedf6e580db93981c9fe095ceb0c0fd818071e7fb5e675cd9`, gated also on the current content being the stock backup; `rc=0`, read back as `0386851f…`, `State: OK`, `data_bytes` 1032192, `corrupted` 0, `upd_marker` 0, and `boot_a` still `f390c4b3…`. `dmesg`: 2027 good PEBs, 0 bad, 0 corrupted, no NAND error. `uboot_b` and every other volume were not written.
- **Cross-driver check [P].** After a 10 s cold power cut, the RAM U-Boot's `mtk-snand` read both volumes back byte for byte: `boot_a` `f390c4b3…` (`sha1` `f390c4b3d2b2b668836490230e61e9b7`, `sha2` `d8344fbd4083f7b39a3731b6654cf643`) and `uboot_a` `0386851f…` (`sha1` `0386851fb455cfcaedf6e580db93981c`, `sha2` `9fe095ceb0c0fd818071e7fb5e675cd9`); `opendot-ubi-vol:uboot_a` `0 uboot_a D 1032192 1032192 4`; `ab-dryrun` `slot=a act=BOOT rec=none fc=0 fit=ok`. The session ended with a power cut.
- **Cold power-on, no USB loader [P].** BL2's USB window (`0e8d:2000`) came and went in about 0.6 s with nothing answering it; about 10 s after power-on the host saw `0525:a4a7` (`Gadget Serial v2.4`), Linux's gadget serial, with a root shell on `ttyGS0`. No reset loop: one BL2 window, then Linux. BROM and BL2 therefore loaded and ran the OpenDot FIT from `uboot_a`, U-Boot ran Design A, and Linux came up from `boot_a`.
- **Linux [P].** `6.12.120-echo64 #1 SMP aarch64`, `/proc/uptime` 9.91 s at the first command.
  - `/chosen`: `opendot,uboot` `2026.10` (as `u-boot,version`), `opendot,slot` `a`, `opendot,boot-reason` `no-record`, `opendot,fail-count`, `opendot,record-seq` and `opendot,trial` 0, `u-boot,bootconf` `conf-1`.
  - **Q8 [P].** `/chosen/opendot,el` `00 00 00 02` (EL2) and `opendot,cntfrq` `00 c6 5d 40` (13,000,000 Hz), and the kernel logged `CPU: All CPU(s) started at EL2`: on NAND boot BL31 enters U-Boot at EL2 and leaves `CNTFRQ_EL0` at 13 MHz.
  - **Four CPUs [P].** `psci: PSCIv1.1 detected in firmware`, `smp: Brought up 1 node, 4 CPUs`, `nproc` 4 and four `processor` lines in `/proc/cpuinfo`: BL31's PSCI `CPU_ON` with the kernel's patch 0006 (section 4.3).
  - `opendot-bootstate` bound to `10007000.watchdog:bootstate`; `mtk-wdt 10007000.watchdog: Watchdog enabled (timeout=31 sec, nowayout=1)` at 0.560 s; `/sys/class/mtd/mtd0..mtd7/flags` all `0x0` (this kernel writes nothing).
- **Warm-reset telemetry [P].** `echo b > /proc/sysrq-trigger` from that shell; the USB loader caught BL2's window in about 7 s and the RAM U-Boot read the record the NAND boot had left:
  - `opendot-prev-stage` `linux` and `opendot-prev-trail` `ilkKpPxXnNuUdrRb`: the main build's Design A path of section 3.11 from `init` to the Linux jump (key guard and CPLD read, `nand-ok`, `ubi-ok`, `decide`, `slot-ok`, `linux`), with no failure mark (`M`, `A` or `F`);
  - `opendot-nonrst-now` `0x00000000 0x00000000 0x0000a203`: `OD_STATE` `0xA2` (booting the committed slot A, section 5.4), written by the main U-Boot before the jump and left in place by the abnormal `sysrq b` end, with BL2's 3 in [3:0]; `opendot-wdt-sta` 0;
  - `opendot-pstore` `sig=0x43474244 start=18293 size=18293`.
- **Not answered.** Q9: `dmesg` shows `PSCIv1.1 detected in firmware` and the `mtk-wdt` probe, not which handler carries out a reset, and no PSCI `SYSTEM_RESET` was sent (`sysrq b` is the only reset of this run). The deadman timer of the FIT (120 s) was disarmed with `: > /keepalive` and never fired.
- **Left in place.** The unit was powered off with the OpenDot `boot_a` and `uboot_a` above, ready for Phase 5 (`system_a/b` and the rollback matrix). Way back: the stock `boot_a` and `uboot_a` backups, restored from the RAM flasher as Drill B restored `boot_a`.

### 3.13 Phase 5a Design A rollback and fault-injection matrix (2026-12-18 `[P]`)

One run on 2026-12-18, on the USB test unit only, never on `echo1`, with the main `u-boot.bin` of section 3.12 in `uboot_a` and PR #14's RO FIT in `boot_a`, and no button press. The NAND-booted Linux writes nothing (`mtd0..mtd7` flags `0x0`), so every write was a flasher session as in section 3.12: a catch of BL2's USB window, the RAM U-Boot (`phase3-ram-linux`), `fastboot boot` of the RAM flasher FIT, a gated `ubiupdatevol`, then `reboot -f` back to NAND. The in-trial commit of section 5.5 is therefore simulated: trial boot, `reboot -f`, then a flasher session writes the committed record. The resets were `busybox reboot -f`, `echo b > /proc/sysrq-trigger`, `reboot(2)` with `try-b` or `bootloader` from a small static helper (BusyBox `reboot` cannot pass an argument), the RAM U-Boot's `fastboot reboot`, and genuine power cuts. Each NAND boot was checked by one line built from `/chosen` (`opendot,slot`, `boot-reason`, `trial`, `fail-count`, `record-seq`, `el`), `nproc` and the `bootargs` slot suffix, against the verdict of a host harness linked against the real `opendot_ab.c` (53 of 53 parse and decision cases passed before the run).

**Write gates.** Every write went through one wrapper around `ubiupdatevol`, with the pre-write gates kept apart from the post-write checks:
- pre-write gates, which abort with nothing written: the target hard-allowlisted to `8:boot_b` and `11:cache`; `ubi0/mtd_num` 7; `mtd0..mtd6` flags `0x0` and `mtd7` `0x400`; the volume's name; the image size (`boot_b` at most 13,676,544 B, `cache` 516,096 B for a test record or 5,160,960 B for the stock restore); the image's SHA-256 equal to the trusted manifest;
- post-write checks: readback SHA-256, `upd_marker` 0 and `corrupted` 0.

All 14 writes (4 to `boot_b`, 10 to `cache`) passed both; no gate or check failed. `uboot_a`, `boot_a`, `uboot_b`, `tee*`, `idme_nand`, `persist`, `misc`, `system_*` and `mtd0..mtd6` were never written, and the T10 readback shows `uboot_a` and `boot_a` unchanged. Every attach reported 2027 good PEBs, 0 bad and 0 corrupted.

**Test records.** A test `cache` image is two LEBs (516,096 B): one 64-B record of section 5.3 at offset 0 of LEB 0 and of LEB 1, each padded with `0xFF`, exactly what `od_read_record()` reads; LEBs 2 to 19 stay unmapped. The record has no trial field: a trial is `OD_STATE` `0xB1`, which `reboot try-b` writes through `reboot-mode-opendot`. The stock `cache` (Fire OS's UBIFS) reads as two invalid copies, so it gives `no-record`.

In the table, a boot line reads slot, `boot-reason`, then the other `/chosen` values; every NAND boot also had `el` 2 and four CPUs. `NONRST_REG2` values in capitals were read in Linux with `devmem`, the others by the RAM U-Boot after a catch. A normal boot reached the USB gadget about 11 s after the reset.

| Test | Setup and trigger | Next boot | Other evidence | Result |
|---|---|---|---|---|
| FL1, T2 (N1) | `boot_b` and `cache` first checked against the local backups; `boot_b` ← the RO FIT (`469cd55f…`), `cache` ← `a`, seq 1 | `a normal trial=0 fc=0 seq=1`, suffix `_a` | | [P] |
| T1 | `busybox reboot -f` from NAND Linux, caught | | BL2's USB window 5.2 s after the command; `NONRST_REG2` `0x0000e003`, not the expected `0x0000c003` (bit 13, below); `prev-stage` `linux`, `prev-trail` `ilkKpPxXnNuUdrRb`; `wdt-sta` 0 | [P], bit 13 |
| T1b | `fastboot reboot` from that RAM U-Boot | `a normal trial=0 fc=0 seq=1`, not `manual` | the pstore console of the T1 boot ends with `reboot: Restarting system` | [P] |
| T1c | kprobes on the PSCI and `mtk-wdt` restart handlers | | the kernel has no `/sys/kernel/tracing/kprobe_events` | skipped |
| T3 trial | `reboot try-b` | `b trial trial=1 fc=0 seq=1`, suffix `_b` | `0x0000B300` | [P] |
| T3 commit | `reboot -f`, flasher: `cache` ← `b`, seq 2 | `b normal trial=0 fc=0 seq=2`, suffix `_b` | | [P] |
| FL3 | `cache` ← `a`, seq 3 | `a normal trial=0 fc=0 seq=3` | | [P] |
| T4 | `reboot try-b` gave `b trial trial=1 seq=3` (`0x0000B300`); then `sysrq b`, no commit | `a trial-failed trial=0 fc=0 seq=3` | `0x0000A200`; a failed trial leaves `fail-count` at 0 | [P] |
| FL4 | `boot_b` ← the RO FIT with one byte of `kernel-1` flipped | `a normal trial=0 fc=0 seq=3` | | [P] |
| T5a | `reboot try-b` onto the corrupt `boot_b` | `a trial-load-failed trial=0 fc=0 seq=3`, suffix `_a` | `prev-trail` `ilkKpPxXnNuUdrFrRb`: B's FIT failed its hash (`rF`), A loaded (`rR`) | [P] |
| T5b | flasher: `cache` ← `b`, seq 4 (B committed, still corrupt) | `a fallback trial=0 fc=0 seq=4`, twice (again after a `reboot -f`) | `0x0000A400`; the next catch read the same `drFrRb` trail | [P] |
| T6a | `boot_b` ← the RO FIT; `cache` LEB 0 garbage, LEB 1 `a` seq 6 | `a normal fc=0 seq=6` | LEB 1 used | [P] |
| T6b | LEB 0 `a` seq 7, LEB 1 garbage | `a normal fc=0 seq=7` | LEB 0 used | [P] |
| T6c | both LEBs garbage | `a no-record trial=0 fc=0 seq=0` | | [P] |
| T6d | LEB 0 `a` seq 8, LEB 1 `b` seq 9 | `b normal fc=0 seq=9`, suffix `_b` | the newest valid seq wins | [P] |
| FL10 | `cache` ← `a`, seq 10 (`max_fail` 3) | `a normal trial=0 fc=0 seq=10` | baseline for T7 to T9 | [P] |
| T7 | `sysrq b` in three committed boots | `a normal fc=1`, `a normal fc=2`, then `b fallback trial=0 fc=3`, suffix `_b` | `0x0001A200`, `0x0002A200`, `0x0003B400` | [P] |
| T7b | three more `sysrq b` | `b fallback fc=4`, `b fallback fc=5`, `a both-failing fc=6`, then `b both-failing fc=7` | `0x0006A200`, `0x0007B400`; each `both-failing` boot reached the gadget in 41 s instead of 11 s (the 30 s `bootdelay`) | [P] |
| T7c | in the `b both-failing` boot, `1` into `clear_fail_count` (`0x0007B400` → `0x0000B400`), then `sysrq b`; then `reboot -f` | `a normal fc=1`, then `a normal fc=0` | the count restarts from 0, not from 7 | [P] |
| T8 (M1) | `reboot bootloader` from `a normal fc=0 seq=10` | `a manual trial=0 fc=0 seq=10` after 41 s, against 11 s for `reboot -f` | caught: `NONRST_REG2` `0x0000c103`, `prev-trail` `ilkKpPxXnNuUdrRb`; the RAM U-Boot's `fastboot reboot` then gave `manual` again (41 s), so U-Boot's reset keeps [15:8] | [P] |
| T9 | 5 genuine cold power cycles, 10 s off each, from NAND Linux | 5 × `a normal trial=0 fc=0 seq=10 el=2 cpus=4`, `6.12.120-echo64` | gadget up 9.6 to 10.0 s after power-on | [P] |
| T10 | flasher: `boot_b` and `cache` ← the unit's own backups | `a no-record trial=0 fc=0 seq=0` | readback below | [P] |

**`NONRST_REG2` bit 13 after a NAND `reboot -f` [P].** After a plain `reboot -f` from NAND-booted Linux, whose [3:0] is 0 because the main U-Boot clears it when it writes `OD_STATE` (E4), the next RAM U-Boot read `NONRST_REG2` as `0x0000e003` instead of `0x0000c003`: bit 13 was set on top of the `0xC0` that `reboot-mode-opendot` writes. It did so on all 11 catches after such a reset (T1, T3, FL3 to FL10, T5a, T10). By contrast:
- `reboot bootloader` from the same NAND Linux (`0xC1` in [15:8], and 3 in [3:0] from echo64's `reboot-mode`) arrived as `0x0000c103`;
- `reboot -f` from the RAM flasher Linux, booted through BL2's USB path with 3 left in [3:0], arrived as `0x0000c003`.

Bit 13 thus appears exactly when [3:0] is 0 at a warm reset. The likely source is BL2's or the preloader's warm-reset path, which also writes its 3 into [3:0]; this is not proven. Design A does not change: `od_state_parse()` accepts only `0xA*` and `0xB*`, so `0xE0` is an orderly end like `0xC0`, `fail-count` restarts from 0 and nothing asks for `MANUAL` (T1b, and every boot after a flasher session). Only `0xC1` asks for `MANUAL`, and T8 shows that it arrives unchanged. Future code and tests must not assert `OD_STATE == 0xC0`: an orderly end reads `0xC0` or `0xE0`.

**T10 restore [P].** One flasher session wrote the backed-up stock `boot_b` (13,676,544 B, `ae0d3ba1…`) and `cache` (5,160,960 B), each through the same gates, with the readback SHA-256 in Linux matching the local backup, `upd_marker` 0 and `corrupted` 0. After the flasher's `reboot -f` and another catch, the RAM U-Boot's `mtk-snand` (`ro=1 vols=18 pebs=2027 bad=0`) read `boot_b` as `ae0d3ba1…` (`sha1` `ae0d3ba1bff2e6993d1df18da5b175c1`, `sha2` `578afa0759d0fddc01511561d7f9abf3`; the stock FIT, 7 images), `cache` as matching the local backup (5,160,960 B, 20 LEBs), `boot_a` still `f390c4b3…` and `uboot_a` still `0386851f…`, and `ab-dryrun` gave `slot=a act=BOOT rec=none fc=0 fit=ok`. A `fastboot reboot` then brought back the Phase 4b baseline in NAND Linux, `a no-record trial=0 fc=0 seq=0`. The unit was powered off with OpenDot `uboot_a` and `boot_a` left in place and stock `boot_b` and `cache`.

**Still open.**
- Q9: which handler carries out a reset. The kernel has no kprobes (T1c), so it was not traced; `reboot -f` reset the board in about 5.2 s and kept `NONRST_REG2`.
- Vol+ held (Q10), and with it the `key` and M2 paths: no button was pressed.
- Both FITs corrupt: STOP parks at a prompt that, on the main build, only a power cut ends; checked in the host harness only.
- The ≥ 200 power cuts during commit, and the rest of the Phase 5 row of section 7.2.
- Phase 5b: `system_a/b` with the SquashFS rootfs; this run booted only the RO initramfs FIT. **Outcome (section 3.14):** stage 1 reaches `userdata` on both slots.

### 3.14 Phase 5b dual-slot OpenDot OS boot verification (2026-12-18 `[P]`)

Option A of Phase 5b: one run on 2026-12-18, on the USB test unit only, never on `echo1`, with the main `u-boot.bin` of section 3.12 in `uboot_a`. All writes were made in one RAM flasher session as in section 3.13, each through the gated `ubiupdatevol` wrapper (`GATES OK`, then `WROTE` with the readback SHA-256); the volumes first matched the Phase 5a end state and the local backups.

**Images and writes [P].**
- `system_a` (`ubi0_9`) and `system_b` (`ubi0_10`) ← PR #14's CI `system-cannoli-base.sqfs`, unmodified (6,512,640 B, SHA-256 `f6374f59…`, as in PR #14's `SHA256SUMS`).
- `boot_b` (`ubi0_8`) and `boot_a` (`ubi0_7`) ← `cannoli-612-phase5b-boot.itb` (5,690,196 B, SHA-256 `9e02a5d6…`): `kernel-1` and `fdt-1` with `mt8519-amazon-cannoli-ro.dtb` and no ramdisk overlay, so the real `stage1/init` of the image runs.
- `cache` (`ubi0_11`) ← a Design A test record (section 3.13), `a`, seq 1.

`stage1/init` needs the read-only device tree: it reads `/sys/class/mtd/mtd7/flags` and refuses to attach UBI (`mtd7 is writable, refusing to attach UBI`) if `MTD_WRITEABLE` is set, and then checks that `ubi0` is in `ro_mode`. The flasher's device tree, which leaves `mtd7` writable, therefore cannot be used to boot `system_*`. Later builds accept a writable `mtd7`, but only from a kernel with the [write guard](buildroot.md#writes-to-nand).

**Cross-check in U-Boot after a cold power cut [P].** The RAM U-Boot's `mtk-snand` (`ro=1 vols=18 pebs=2027 bad=0`) read `boot_a` and `boot_b` both as `f709a442…0eee4040`, the host-computed hash of the FIT padded with `0xFF` to the 53-LEB volume; `ubi-fit` gave `size=5690196 images=2` for each, `system_a/b` 508 LEBs and `cache` 20 LEBs, and `ab-dryrun` gave `slot=a act=BOOT rec=1 fc=0 fit=ok`.

**Autonomous cold NAND boot of each slot [P].** Power off for 10 s, no loader at power-on; the USB loader was armed 3 s after BL2's USB window had passed, so it caught only the warm reset that `stage1/init` makes with `sysrq b` when it stops. The RAM U-Boot then read the telemetry, and the read-only RAM verify FIT read `/sys/fs/pstore/console-ramoops-0`. Before slot B, a flasher session wrote `cache` ← `b`, seq 2.

| | Slot A (`a`, seq 1) | Slot B (`b`, seq 2) |
|---|---|---|
| `nonrst-now` | `0x0000a203` | `0x0000b203` |
| `prev-stage` / `prev-trail` | `linux` / `ilkKpPxXnNuUdrRb` | `linux` / `ilkKpPxXnNuUdrRb` |
| pstore size | 18,592 B | 18,761 B |
| kernel | `6.12.120-echo64`, `PSCIv1.1`, 4 CPUs, `All CPU(s) started at EL2` | same |
| watchdog | `mtk-wdt` `Watchdog enabled (timeout=31 sec, nowayout=1)`, `opendot-watchdogd: starting` | same |
| stage 1 | `opendot-stage1: booting system_a` | `opendot-stage1: booting system_b` |
| UBI | `MTD device 7 is write-protected, attach in read-only mode`, 2027 good PEBs, 0 bad, 0 corrupted | same |
| `ubiblock` | `block ubiblock0_9: created from ubi0:9(system_a)` | `block ubiblock0_10: created from ubi0:10(system_b)` |
| SquashFS, overlay, `/sbin/init` | passed, inferred (below) | same |
| `userdata` | UBIFS `mounted UBI device 0, volume 12, name "userdata", R/O mode` | same |
| Wi-Fi | `opendot-stage1: copied /mnt/data/misc/wifi/wpa_supplicant.conf` | same |
| end | `opendot-stage1: no SSH authorized_keys; resetting`, then `sysrq: Resetting` | same |

The kernel logs no line when the SquashFS mounts. That it mounted, with the overlay and an executable `/sbin/init`, is inferred from the order of `stage1/init`: it reaches `userdata` only after all three succeed, and neither `did not mount` nor `has no /sbin/init` appeared.

**Finding.** The stock `userdata`, mounted read-only, already holds `/data/misc/wifi/wpa_supplicant.conf`, which stage 1 copied into the new root. The only thing missing before `switch_root` into the full userspace is an SSH `authorized_keys`, in the image or in one of the `userdata` paths that stage 1 checks.

**End state.** A last flasher session wrote `cache` ← `a`, seq 3; `ab-dryrun` then gave `slot=a act=BOOT rec=3 fc=0 fit=ok`. `boot_a` and `boot_b` hold the Phase 5b FIT, `system_a` and `system_b` the OpenDot SquashFS. Each flasher session ended with `ubidetach`, `sync` and `reboot -f` into the RAM U-Boot, and power was cut only there. The unit is powered off. `uboot_a/b`, `tee*`, `idme_nand`, `persist`, `misc`, `userdata` and `mtd0..mtd6` were not written.

**Full userspace boot with `authorized_keys` (2026-12-18 `[P]`).** A follow-up run on the same USB test unit, with the end state above in place.
- **The one `userdata` write.** A RAM flasher session mounted `userdata` (`ubi0:12`) read-write and added a single public SSH key file at `/techo5-linux/authorized_keys` (107 B, mode `0600`, owner `0:0`, SHA-256 `d5f21a58…`); no other file was changed. The first read-write UBIFS mount replayed the stock journal cleanly (`recovery needed`, then `recovery completed`). The session then ran `sync`, `umount`, `ubidetach` and `reboot -f` into the RAM U-Boot, and power was cut there.
- **Autonomous cold NAND boot [P].** Power off for 10 s, no loader armed. The USB gadget (`0525:a4a7`) appeared about 9.7 s after power-on, and the `opendot login:` prompt on `ttyGS0` at about 13.3 s; `root` logged in with an empty password. `stage1/init` logged `booting system_a`, created `ubiblock0_9` from `system_a`, mounted `userdata` read-only, copied the stock `wpa_supplicant.conf` and `/techo5-linux/authorized_keys`, unmounted `userdata` and did `switch_root`.
- **The running system [P].** Buildroot `2026.02.3`, Linux `6.12.120-echo64`, `nproc` 4; `/chosen` gave `slot` `a`, `el` 2, `boot-reason` `normal`, `fail-count` 0. `/` is an overlayfs over the SquashFS on `ubiblock0_9` (`system_a`), and `userdata` is no longer mounted. `mtd0..mtd7` all have flags `0x0`, and `ubi0` has `ro_mode` 1 with 2027 good PEBs, 0 bad and 0 corrupted. `opendot-watchdogd` and `dropbear` run, `dropbear` listens on port 22, `opendot-bootstate` is bound to the watchdog, and `/root/.ssh/authorized_keys` (107 B, `0600`) hashes to the staged key.
- **Not tested: Wi-Fi and SSH over the LAN.** The stock Fire OS `wpa_supplicant.conf` that stage 1 copied from `userdata` (96 B) has no `network` block (`wifi: no network block in /etc/wpa_supplicant/wpa_supplicant.conf`): `wlan0` exists but is down, with no IPv4 address and no default route. `opendot-watchdogd` feeds the watchdog for 180 s after boot and then only while `wlan0` has carrier, IPv4 and a default route and port 22 listens, so it has not cleared `fail_count` in this run. A valid `wpa_supplicant.conf` at `/techo5-linux/wpa_supplicant.conf` on `userdata` takes precedence over the stock file.
- **Clean reboot [P].** `reboot -f` from `ttyGS0` at about 61 s of uptime was caught in the RAM U-Boot with `prev-stage` `linux`, `prev-trail` `ilkKpPxXnNuUdrRb` and `nonrst-now` `0x0000e003`, with the bit 13 of section 3.13 set on top of `0xC0`. The unit was powered off there.

### 3.15 Phase 6 dual-slot bootloader (`uboot_b`, 2026-12-18 `[P]`)

Option C of Phase 6: one run on 2026-12-18, on the USB test unit only, never on `echo1`, starting from the end state of section 3.14. It writes the OpenDot U-Boot of section 3.12 into the backup slot `uboot_b`, so both bootloader copies are the same OpenDot build.

**The write [P].** One RAM flasher session (section 3.12) wrote `uboot_b` (`ubi0_1`) with the same image as `uboot_a`: mainline U-Boot `v2026.10`, packed as a 4-LEB FIT zero-padded to 1,032,192 B with `anti-rollback-version = 2`, SHA-256 `0386851f…5cd9`.
- **Gate.** The checks and the `ubiupdatevol` ran as one script, `gate6.sh`, pushed to `/tmp` and started with `sh`. The first attempt sent the same gate as one shell line, which BusyBox `ash` truncated at about 1024 characters and left at a continuation prompt; it was cancelled with `^C` before anything ran. Multi-check gates over the serial console therefore go into a script file.
- **Before the write [P].** `mtd0..mtd6` flags `0x0`, `mtd7` `0x400`, `ubi0` `mtd_num` 7; `ubinfo /dev/ubi0_1` showed `uboot_b`, 4 LEBs (1,032,192 B) and `State: OK`; `uboot_b` still held the stock image of the backup (`41081086…204f`), `uboot_a` held `0386851f…5cd9`, and the staged image had 1,032,192 B and SHA-256 `0386851f…5cd9`. `GATES_OK`, then `ubiupdatevol` returned 0.
- **Linux readback [P].** `/dev/ubi0_0` and `/dev/ubi0_1` both hash to `0386851f…5cd9`; `uboot_b` `data_bytes` 1032192, `corrupted` 0, `upd_marker` 0; `ubi0` 2027 good PEBs, 0 bad, 0 corrupted. The session removed the staged files, ran `ubidetach`, `sync` and `reboot -f` into the RAM U-Boot, and power was cut there.

**Cross-check in U-Boot after a cold power cut [P].** After 10 s without power, the RAM U-Boot's `mtk-snand` (`ro=1 vols=18 pebs=2027 bad=0`) read both volumes as 4 LEBs of 1,032,192 B, and both hash to the same SHA-256:

`uboot_a` = `uboot_b` = `0386851fb455cfcaedf6e580db93981c9fe095ceb0c0fd818071e7fb5e675cd9`

`ab-dryrun` gave `slot=a act=BOOT rec=3 fc=0 fit=ok`.

**Final autonomous cold NAND boot [P].** Power off for 10 s, no loader armed. The USB gadget (`0525:a4a7`) appeared after about 8 s, and `root` logged in on `ttyGS0`: Linux `6.12.120-echo64`, `nproc` 4, `/chosen` `slot` `a`, `el` 2, `boot-reason` `normal`, `fail-count` 0, `opendot-watchdogd` and `dropbear` running, `mtd0..mtd7` `0x0`, `ubi0` `ro_mode` 1. `reboot -f` was caught in the RAM U-Boot with `prev-stage` `linux`, `prev-trail` `ilkKpPxXnNuUdrRb` and `nonrst-now` `0x0000e003`, and the unit was powered off there.

**End state.** No Amazon U-Boot and no Amazon OS is left in `uboot_a/b`, `boot_a/b` or `system_a/b`: both bootloader slots hold OpenDot U-Boot `v2026.10`, both kernel slots the Phase 5b FIT and both system slots the OpenDot SquashFS. Only the signed low-level stock firmware remains: the BROM and BL2, `tee*`, `scp*` and `mcupm*`. Which `uboot_*` BL2 itself starts is still Q5; BL2 has not yet been seen to boot `uboot_b`. **Way back:** restore the stock `ubi_uboot_b.bin` (`41081086…204f`) from the off-repo backup through the RAM flasher, with the same gate.

### 3.16 Trial reachability gate and genuine watchdog fallback (2026-12-18 `[P]`)

One run on 2026-12-18, on the USB test unit only, never on `echo1`, with PR #22's supervisor (section 5.5). Both `uboot_*` hold the OpenDot U-Boot of section 3.12. Six writes in four RAM flasher sessions, each through a gate that allowlists `boot_a`, `boot_b` and `cache` with fixed image hashes and refuses a `boot_*` write unless both `cache` copies name the other slot as active; every write passed its readback, `upd_marker` 0 and `corrupted` 0. Approved by Jakub; plan reviewed by `reviewer` and `risk-reviewer`.

**Images.** FIT_NEW: PR #22's CI kernel (head `a9b18fe`) with the RO DTB of PR #14 (`5a002bbf…`), packed as in section 3.14 (`0279cfc3…`, 5,697,536 B); its built-in initramfs holds the new supervisor and a `stage1/init` identical to the repository's. FIT_HANG (`675510c6…`, 25,132 B): the same FIT layout and DTB, but `kernel-1` is a 4 KiB arm64 Image whose first instruction is `b .`, so it spins right after `bootm`, before the kernel and its watchdog driver. Records `a`/`b` with flags 0x07 and `max_fail` 3.

**Timing reference.** `busybox reboot -f` from NAND Linux to the next USB gadget: 11 and 12 s; a cold power-on to the gadget: 10 s. U-Boot's watchdog is 15 s (`CONFIG_WATCHDOG_TIMEOUT_MSECS`), so a hang that it ends adds at least 15 s plus a second BL2 and U-Boot pass; a `bootm` that returned would add only that pass (its `; reset`).

| Test | Setup and trigger | Result | Evidence |
|---|---|---|---|
| S1 | `boot_a` ← FIT_NEW (record `b`, seq 4) | `ab-dryrun` `slot=b rec=4 fc=0 fit=ok`; cold boot `b normal seq=4` | [P] |
| R1 | `reboot try-a`; the Mac logs in over SSH and creates `/run/opendot/reachable` | `a trial trial=1`; `confirmed at 26 s`; still on `a` at 435 s of uptime; `reboot` → `b normal fc=0` | [P] |
| R2 ×3 | `reboot try-a`; no confirmation (run 3: only a key the board rejects, refused 6 times) | each: `trial not confirmed by 300 s, not feeding` at 301 s, reset at about 320 s of uptime with no `reboot`/`sysrq` line in the pstore console, then `b trial-failed trial=0 fc=0 seq=4` | [P] 3/3 |
| R3 | `reboot try-a`, confirmed, then `kill -STOP` of the supervisor | reset about 30 s after its last feed (`NOWAYOUT`), `b trial-failed fc=0` | [P] |
| S2 | `cache` ← `a` seq 5 (commit after R1), then `boot_b` ← FIT_HANG | `ab-dryrun` `slot=a rec=5 fit=ok`; cold boot `a normal seq=5`, `committed boot` | [P] |
| H1 ×3 | `reboot try-b` onto FIT_HANG | gadget 37 s after the command each time (reference 11–12 s), then `a trial-failed trial=0 fc=0 seq=5` | [P] 3/3 |
| S3 | `cache` ← `b` seq 6 (the hanging slot committed) | `ab-dryrun` `slot=b rec=6 fc=0 fit=ok` | [P] |
| H2 | cold power-on, no command | three watchdog resets in U-Boot, then `a fallback trial=0 fc=3 seq=6`; gadget 83 s after power-on (cold reference 10 s, so about 24 s per hang); `cleared fail count 3` at 611 s of uptime, 600 s after `network up` | [P] |
| S4 | `cache` ← `a` seq 7, then `boot_b` ← FIT_NEW | `ab-dryrun` `slot=a rec=7 fc=0 fit=ok`; two cold boots `a normal fc=0 seq=7` | [P] |
| E3 | `reboot try-b` onto FIT_NEW with PR #20's system, confirmed | `b trial trial=1 seq=7`, `confirmed at 26 s`, still up at 433 s; `reboot` → `a normal fc=0 seq=7` | [P] |
| C1a | `sysrq b` on the committed slot `a` | `a normal fc=1 seq=7`, `committed boot`; `cleared fail count 1` at 611 s of uptime, 600 s after `network up` | [P] |
| C1b | access point made unreachable on the board: network pointed at an SSID that does not exist, `reassociate`, 900 s, then `reconfigure` back (all three `wpa_cli` calls returned `OK`); watched over the USB console | same `boot_id` from 640 s to past 2000 s of uptime, no reset; `network lost` at 701 s, never `not feeding`; `wpa_supplicant`, `udhcpc` and `dropbear` kept running | [P] for the supervisor |

**Power cut during C1 [P].** The plug was switched off by accident about 480 s into the first C1 run (NAND Linux, UBI read-only, no write in progress). After power-on: `a normal fc=0 seq=7`, `ro_mode` 1, 2027 good PEBs, 0 bad, 0 corrupted, every volume `corrupted` 0 and `upd_marker` 0. C1 was then run again from the start; the interrupted run does not count.

**Wi-Fi did not come back after the simulated outage (cause not established).** After `reconfigure` the real network was configured again and not disabled, but `wpa_state` stayed `SCANNING` with an empty `scan_results`, not even the real access point, for more than 15 minutes; `wlan0` kept its old address and route. The simulation itself completed, so this is the Wi-Fi stack (MT7663 driver or firmware, or `wpa_supplicant`), not the test. It is the case the one-reboot rule of section 5.5 is for; see NET_LOST below. Whether a real access-point outage leaves the stack in the same state is not known.

**NET_LOST [P].** Left alone, watched over the USB console every 2 minutes: `wpa_state` stayed `SCANNING` in all 18 samples, so Wi-Fi did not come back by itself. At 4305.8 s of uptime the pstore console shows `network lost for 3600 s, rebooting once`, then `reboot: Restarting system` (an orderly reboot through the notifiers, no `sysrq`, no watchdog). The next boot was `a normal trial=0 fc=0 seq=7` (`C0`, not counted), associated after 6 s with a lease, address and default route, and SSH worked. The rule worked; Wi-Fi recovering without a reboot did not.

**Watchdog behaviour versus the Wi-Fi fault.** Everything the supervisor and Design A had to do was shown: trials fall back unless confirmed (R2, R3), hangs before the kernel fall back by U-Boot's watchdog (H1, H2), the committed slot is not reset by a lost network (C1b), `FAIL_COUNT` is cleared only after 600 s of network (C1a, H2), and a stack that stays down is rebooted once after an hour (NET_LOST). The scan that never finds an access point again after a long scan for a missing SSID is a separate, unexplained Wi-Fi fault. The next slot after a vendor-loader reset on the no-USB unit is unverified.

**End state.** `uboot_a` = `uboot_b` unchanged; `boot_a` = `boot_b` = FIT_NEW; `system_a` = PR #14, `system_b` = PR #20; `cache` = `a`, seq 7. Historical recovery (now unavailable without USB) used a RAM flasher session to write `boot_b` ← the Phase 5b FIT, `cache` ← `b` seq 4, then `boot_a` ← the Phase 5b FIT (in that order, so the active slot always boots).

**Not shown for `echo1`.** The stock loader path (no `/chosen`, trial semantics on every OpenDot boot); whether anything arms a watchdog at kernel entry under the stock loader (H1 and H2 show only OpenDot U-Boot's own watchdog); a confirmation by Home Assistant; a real access-point outage, DHCP lease expiry, and the cause of the Wi-Fi fault above. Linux still cannot commit a record (`cache` is written only by the USB flasher).

### 3.17 The RAM loader setting (`MT8519_RAM_LOADER`)

`CONFIG_MT8519_RAM_LOADER` (patch `0013`) says that this U-Boot is loaded into RAM and never starts the installed system by itself. Until this setting existed, the board code took "fastboot is built" for the same statement. A RAM image without fastboot, such as the loader for the installer page ([its protocol](web-loader-protocol.md)), would have lost the DRYRUN and the device tree changes for the handover, and `board_late_init()` could have gone on into the ordinary start from the flash.

The setting is `y` in `phase1-usb`, `phase2-ro-ubi` and `phase3-ram-linux`, and the gates require it there. It is off in `ram-bringup` and in the main build, whose gate forbids it. All `.bin` and `.dtb` files stayed byte for byte the same when it was introduced; only the `.config` files gained the line.

`opendot_start.h` holds the decisions as plain functions, and `tests/test_opendot_start.c` checks every combination of their inputs on the host:

| Build | Exception level | `board_late_init()` |
|---|---|---|
| main (no RAM loader, UBI) | any | the ordinary decision of section 5.5; keys and flash are read only outside EL3, as before |
| `ram-bringup` (no RAM loader, no UBI) | any | returns after the report |
| RAM loader with fastboot | any | returns to fastboot, no key and no flash access |
| fastboot and UBI, no RAM loader | | does not build |
| RAM loader without fastboot | 3 | returns to the loader, no key and no flash access |
| RAM loader without fastboot | not 3 | refused: stage `z`, then `bootcmd` is `reset`; no key and no flash access |

- **The fastboot images do not refuse another exception level.** They report it as `opendot-el`, and their bytes had to stay the same.
- **Fastboot with UBI needs the setting.** Before it existed, such a build returned to fastboot. Without the setting it would now start a slot, so the Makefile of the board stops it. A build with fastboot and without UBI is not affected: it has no slot to start and returns to fastboot as before. `tests/test_board_makefile.sh` runs this Makefile with every combination of the settings. The first version of the setting also refused fastboot without UBI, by mistake.
- **No way into the ordinary start.** In a RAM loader without fastboot, `opendot_boot` returns a failure before it looks for a slot. The compiler drops the code behind it, so `od_fit_boot()` is not in the image.
- **`diag.c`** is built for every RAM loader with UBI. The `getvar` and `oem` handlers stay fastboot only. A loader without fastboot gets `od_diag_dryrun()` instead, which checks the exception level first, runs the same code as `oem ab-dryrun`, and has the signature of the `dryrun` hook of the protocol core. The Makefile stops such a build when `MT8519_EL3_LINUX` or another setting that the dry run needs is missing.
- **Memory map and handover** are those of `phase3-ram-linux`: the image is at `0x47000000`, 16 MiB at most. With fastboot the values come from `FASTBOOT_BUF_ADDR` and `FASTBOOT_BUF_SIZE`; without it they are constants in `cannoli.h`. With fastboot the start command is in `fastboot_bootcmd`, as before. Without it there is no command in the environment and no `opendot_fit_addr`: the loader calls `od_ram_start()` with the size of the checked image ([only the checked bytes start](web-loader-protocol.md#only-the-checked-bytes-start)). `tests/test_opendot_ram_start.c` runs this function on the host: `tools/build-bootloader.sh` cuts it out of `cannoli.c`, and the test stands in for the memory and the command line of U-Boot. Nothing in U-Boot calls the function yet.
- **Identity.** A RAM loader without fastboot names itself `web-loader` in the telemetry record and has the USB serial number text `OPENDOT-INSTALLER`.

No build of `tools/build-bootloader.sh` is a RAM loader without fastboot yet. It comes with the USB function that carries the protocol.

## 4. Memory map and exception-level contract

### 4.1 Reserved memory (`mt8519-amazon-common.dtsi`) [S]

DRAM is `0x40000000–0x60000000` (512 MiB). Every region below is `no-map`.

| Region | Start | Size | End (exclusive) | Notes |
|---|---|---|---|---|
| `atf-logbuf` | `0x42fc0000` | `0x40000` | `0x43000000` | |
| `atf` (BL31) | `0x43000000` | `0x30000` | `0x43030000` | secure |
| `optee` | `0x43040000` | `0x300000` | `0x43340000` | secure |
| `mboot-params` | `0x44400000` | `0x10000` | `0x44410000` | stock boot parameters, probably from BL2; dumped in Phase 1 |
| `ramoops` | `0x44410000` | `0xe0000` | `0x444f0000` | **U-Boot never clears it**: it carries panic logs from failed trials across warm resets |
| `minidump` | `0x444f0000` | `0x10000` | `0x44500000` | `0x444f0020` is where patch 0006 saves the DTB pointer; U-Boot leaves it alone |
| `mrdump-cb` | `0x44500000` | `0x2000` | `0x44502000` | |
| `kedump` | `0x44502000` | `0x10000` | `0x44512000` | |
| `tinysys` (SCP) | `0x48000000` | `0xe0000` | `0x480e0000` | loaded by BL2 |
| `tinysys-ipc-rx` | `0x480e0000` | `0x10000` | `0x480f0000` | |
| `tinysys-ipc-tx` | `0x480f0000` | `0x10000` | `0x48100000` | |
| `adsp` | `0x50000000` | `0xf00000` | `0x50f00000` | |

### 4.2 OpenDot allocation [A, gated in Phases 0 and 1]

| Use | Address or window | Limit and reasoning |
|---|---|---|
| Unused | `0x40000000–0x40200000` | not touched; BL2's use is unknown |
| Linux `Image` (`kernel-1` load = entry) | `0x40200000` [S] | 2 MiB-aligned. Gate: `0x40200000 + image_size < 0x42fc0000` (45.75 MiB; today's `Image` is 9,875,464 B [S]) |
| Gap | `0x43340000–0x44400000` | unused |
| `CONFIG_TEXT_BASE` | `0x44e00000` | `u-boot.bin` ≤ 921,600 B, so it ends by `0x44EE1000`; BSS below `0x44F40000` |
| Early stack, early malloc, global data (before relocation) | **above** `__bss_start`: `INIT_SP_RELATIVE` (defaulted to `y` by `POSITION_INDEPENDENT`, asserted by gate 2) starts the stack at `__bss_start + SYS_INIT_SP_BSS_OFFSET` (`0x80000`), growing down; early malloc and global data sit just below that top | U-Boot's whole pre-relocation footprint is `[0x44e00000, max(__bss_end, __bss_start + 0x80000))`. Gate: the top stays below `0x47000000` and clear of every `reserved-memory` region (section 3.4, gates 2 and 5) |
| `fdt_addr_r` (`fdt-1` load) | `0x46000000` [S] | used in place, with `SYS_FDT_PAD = 0x3000` for the `/chosen` fixups |
| `scriptaddr` | `0x46800000` | 1 MiB |
| echo64 stock-U-Boot fastboot buffer | `0x47000000–0x48000000` [S] | `FASTBOOT_BUF_ADDR` of the USB builds (`phase1-usb`, `phase2-ro-ubi`, `phase3-ram-linux`; 16 MiB, sections 3.7 to 3.9). Gate 5 checks it against every other window, `reserved-memory` and DRAM |
| OpenDot telemetry record | `0x444f0100–0x444f0500`, inside `minidump` | written by every build since PR #17 (section 3.11; first by `u-boot-phase1-usb.bin`, section 3.7); clear of the DTB pointer at `0x444f0020` |
| `loadaddr` (FIT staging; `opendot-ubi-fit` in the USB builds) | `0x48200000`, size `0x7C00000` | ends at `0x4FE00000`, below `adsp`. A `boot_*` FIT of at most `0xD0B000` ends by `0x48F0B000` |
| initramfs (`ramdisk-1` load) | `0x52000000` [S] | kept in place; limit `0x5C000000` |
| U-Boot after relocation | `0x5C000000–0x60000000` | `ram_top = 0x60000000`. From the top down: MMU tables, relocated U-Boot, a 32 MiB malloc area (attaching UBI's 2027 PEBs needs a few MiB), global data, the relocated DTB, then the stack. Gate: `bdinfo` shows `relocaddr`, `malloc` and `sp` at or above `0x5C000000`. If firmware is found using the top of DRAM, cap it with `board_get_usable_ram_top()` |

- **MMU map (`mem_map`).** DRAM is normal cacheable memory, but the secure carve-out `0x42fc0000–0x43340000` stays unmapped, so no speculative non-secure access can raise an SError. `0x48000000–0x48100000` and `0x50000000–0x50f00000` may also stay unmapped. Peripherals at `0x0c000000–0x12000000` are device memory.
- **LMB.** The control DTB carries the same `/reserved-memory` nodes, so `lmb` refuses loads into them (`boot/image-fdt.c:131` at `v2026.10`) [S].

### 4.3 Entry level and the kernel handoff

U-Boot reads `CurrentEL` in `board_init_f` and logs it.

| Entry level | When | U-Boot behaviour | Linux boot |
|---|---|---|---|
| **NS-EL2, AArch64** ([P] from NAND, Phase 4b, section 3.12) | behind BL31, from NAND or as a second stage | no GIC secure init, no `CNTFRQ` write; the `psci` node and `enable-method = "psci"` are passed through unchanged | allowed |
| NS-EL1 [A] | if BL31 enters non-secure code at EL1 | as above; the `MTK_SIP_KERNEL_BOOT` call then raises the kernel to EL2 | allowed after the Phase 1 gate |
| EL3, no BL31 | direct RAM bring-up only | `CNTFRQ_EL0 = 13000000`; diagnostics only. `phase3-ram-linux` adds the GIC secure init, `MDCR_EL3 = 0` and the PSCI vectors (section 3.9) | **refused** by Design A; `fastboot boot` of the USB builds runs it, at EL2 behind U-Boot's EL3 vectors in `phase3-ram-linux` |

**The USB RAM path runs at EL3 [P, Run 2 in section 3.7].** BL2's USB download path enters U-Boot at EL3 with no BL31 before it. On NAND boot, BL31 enters U-Boot at EL2 and stays resident [P, Phase 4b in section 3.12]: `/chosen/opendot,el` 2, `CNTFRQ_EL0` 13 MHz, and Linux brings up four CPUs through PSCI at EL2. Consequences for Phase 1:
- The refusal in the last row is Design A's decision (`E0`, section 5.5). The Phase 1 USB build only reports it, because `MTD_UBI` is off, so its `fastboot boot` still runs `bootm`.
- A Linux started that way has no BL31 behind it [A]: no PSCI `CPU_ON` for CPUs 1–3, no PSCI reset, and nothing to answer the `MTK_SIP_KERNEL_BOOT` call of patch 0006.
- RAM Linux tests on this path therefore boot one CPU and reset through the watchdog. `phase3-ram-linux` (section 3.9) provides the EL3 side: its drop to EL2, the GIC secure init, `MDCR_EL3 = 0`, and PSCI vectors that answer the SiP call of patch 0006 with `0xFFFFFFFF`, with `/psci` disabled so the kernel starts no other CPU. `nproc` = 4 at EL2 needs BL31, so it is not reachable on this path.

**Kernel entry contract** (arm64 `booting.rst`):
- MMU and D-cache off, cleaned to the point of coherency.
- `x0` is the DTB address; `x1`–`x3` are 0.
- Only the primary CPU runs. BL31 starts the others through PSCI `CPU_ON`.
- `CNTFRQ_EL0` reads 13 MHz; BL31 has to have set it. **[P], Phase 4b (section 3.12):** U-Boot at EL2 read 13,000,000 from NAND boot.

**`MTK_SIP_KERNEL_BOOT` (`0x82000115`, SMC32 SiP, `x4 = 1` for AArch64).**
- BL31 v1.6 defaults to AArch32 for secondary CPUs. Without this call, PSCI `CPU_ON` starts CPUs 1–3 in AArch32 and SMP bring-up times out [S].
- BL31 does not return to the next instruction: it resumes at `x1` and clobbers `x0`. That is why echo64 patch 0006 saves the DTB pointer at `0x444f0020`.
- **Stage 1 (Phases 1–5):** keep patch 0006, which is proven on hardware. U-Boot does not issue the call.
- **Stage 2 (Phase 6 candidate):**
  - `board_prep_linux()` calls a small assembly stub, which puts its own resume label in `x1`, sets `x4 = 1`, issues `smc #0` and restores its registers from the stack.
  - Phase 1 tests every combination of {U-Boot SiP, kernel with 0006, kernel without 0006} and checks `nproc = 4` and `CPU: All CPU(s) started at EL2`.
  - If U-Boot's call alone passes, patch 0006 (a `head.S` change that cannot go upstream) can go.
- **No eFuse or anti-rollback SiP calls.** U-Boot never issues one.

## 5. Fail-safe A/B (Design A)

### 5.1 Design A versus Design B

- **Design A:** U-Boot never writes NAND. The slot record is stored twice in `cache`, and the one-shot trial is held in a TOPRGU scratch register.
- **Design B:** a U-Boot environment in UBI, plus `bootcount`.

| Criterion | Design A | Design B |
|---|---|---|
| NAND writes by U-Boot | **none**, five defence-in-depth layers (section 5.2) | every boot, and every `saveenv` |
| NAND driver scope | read path only | also a bit-exact port of patch 0011's sub-page program path. A parity bug corrupts the UBI that TECHO5 and Fire OS share |
| UBI attach | `ro_mode`: no scrub, wear-levelling or erase | read-write; scrub and wear-levelling can run during attach |
| UBI layout change | none (reuses `cache`) | new `env` volumes with 0 free PEBs, so another volume must shrink |
| Power loss during a commit | each copy is written by an atomic LEB change, one copy after the other: the old record or the new, never neither | the redundant environment covers it; writes during attach are not covered |
| Power loss during a trial | power-on reset clears the scratch register, so the last committed slot boots | the count persists |
| Wear | two 4 KiB LEB changes per record update, from Linux only | a write on every boot |

**Decision: Design A.** If the Phase 1 survey shows `NONRST_REG` (`0x10007020`) is entirely unused, the fail counter can move to mainline `u-boot,bootcount-syscon` instead of custom bits.

**Scope.** Design A as written assumes both `boot_*`/`system_*` pairs belong to OpenDot. That is true on the USB test unit, and from Phase 6. It also needs OpenDot U-Boot in `uboot_*` (Phase 4b and later), or in RAM (Phase 3): with U-Boot as a second stage in `boot_a` (Phase 4a), slot A has no kernel FIT, and a vendor U-Boot that picks `boot_b` never runs OpenDot U-Boot. On `echo1`, slot B is TECHO5 and stays the default ([recovery limits](recovery-limits.md)). A kernel A/B confined to slot A needs its own design and Jakub's approval; it is out of scope here.

### 5.2 NAND read-only in U-Boot: five defence-in-depth layers, all required

1. **Kconfig:** none of the forbidden symbols in section 3.2. `CMD_UBI` only in `fragments/dev.config`; production reads through the C API from board code.
2. **Control DTB:** every `fixed-partitions` child is `read-only`, `ubi0` included. That clears `MTD_WRITEABLE`.
3. **Driver:** program and erase are compiled only with `CONFIG_MTK_SPI_NAND_WRITE`, which no configuration enables.
4. **UBI `ro_mode`:** not independent. It follows from layer 2 (no `MTD_WRITEABLE`), with the shared EC/VID I/O unit of section 1.1 as a bonus trigger. It is listed because it is what stops UBI's own scrub, wear-levelling and erase during attach. Attach with an explicit VID offset of 2048.
5. **CI gate:** the forbidden-symbol scan of `.config`, `nm` showing no program or erase symbols, and `fdtget` showing `read-only` on every partition.

**Read disturb.** BL2 and U-Boot repeatedly read the bootloader and FIT blocks. The Linux image that was read-only for all of the NAND could not refresh them. Under the [write guard](buildroot.md#writes-to-nand) UBI may relocate the FIT blocks in `boot_*`, for wear levelling or when Linux itself reads them and sees correctable bit flips, which nothing does regularly. It never relocates blocks of `uboot_*`. The [weekly read lab](weekly-boot-reads.md) exercises UBI relocation for the two FIT volumes on synthetic NAND. Deployment is pending. Remapping blocks in `uboot_*` still needs risk review.

### 5.3 The slot record in `cache`

- **Claim, once.** Precondition: neither TECHO5 nor Fire OS mounts `cache` (Q3). Then `ubiupdatevol -t` truncates the volume (the only use of `ubiupdatevol` on `cache`), and both copies are written. The installed OpenDot kernel refuses this with `EPERM` under its [write guard](buildroot.md#writes-to-nand), so the flasher does it before the first start.
- **Writes:** `UBI_IOCEBCH` only. That is an atomic LEB change: `ioctl` with `{lnum, bytes = 4096, dtype}`, then one 4096-byte `write()`, on LEB 0 or LEB 1. Done by the agent's `bootctl` module as root.
  - Not `ubiupdatevol`: it rewrites the whole volume and sets the update marker, so a power cut in the middle would destroy both copies.
- **Format:** little-endian, 64 bytes at offset 0, padded with `0xFF` to 4096 bytes.

```
off size field         value
  0   4  magic         0x5242444F ("ODBR")
  4   2  version       1
  6   2  length        64
  8   4  seq           1..0xFFFFFFFE; a is newer when (int32)(a - b) > 0
 12   1  active_slot   0 = A, 1 = B
 13   1  flags         bit0 SLOT_A_BOOTABLE, bit1 SLOT_B_BOOTABLE, bit2 FALLBACK_ALLOWED
 14   1  max_fail      abnormal ends before fallback, 1..7
 15   1  reserved0     0
 16   8  commit_time   UTC seconds, informational
 24   8  build_id_a    first 8 bytes of SHA-256 of the system_a SquashFS
 32   8  build_id_b    same for system_b
 40  20  reserved      0
 60   4  crc32         IEEE 802.3 (zlib) over bytes 0..59
```

- **Valid record:** magic, version, length and CRC all match; `seq` is neither 0 nor `0xFFFFFFFF`; `active_slot` ≤ 1; the active slot's `BOOTABLE` bit is set; `max_fail` is 1..7. A `max_fail` of 0 or above 7 makes the record invalid, because `2 · max_fail` must fit the 4-bit `FAIL_COUNT` (0..15). Linux writes 3 unless configured otherwise.
- **`build_id_a/b` are informational.** The record is protected by a CRC, not a signature, so nothing may trust them. Stage 1 checks `system_X` against the length and SHA-256 built into its own kernel ([Buildroot](buildroot.md), "System binding").
- **U-Boot reads** both LEBs and uses the valid copy with the newest `seq`. If neither copy is valid, it boots slot A with reason `no-record`.
- **Linux writes both copies on every update**, one after the other. The new record gets `seq = newest valid seq + 1`, and both copies get that same record:
  1. the older or invalid copy first (LEB 1 when both are valid with equal `seq`), with `UBI_IOCEBCH`, then read it back and compare;
  2. then the other copy, the same way.

  After step 2 both copies hold the new record, so a later corruption of either copy still leaves the new record in the other. A power cut during step 1 leaves the old record in both copies or the new one in the first; a power cut during step 2 leaves one new and one old or new copy. In every case the newest valid `seq` is the new record or, before step 1 completed, the old one, never neither.
- **Repair.** At every boot the agent reads both copies. When one is invalid or older than the other, it copies the newest valid record, `seq` included, over that copy with one `UBI_IOCEBCH`, then reads it back and compares.
- **Invariant W1.** Before Linux starts writing the inactive slot Y, both copies must say `active = X` with Y's `BOOTABLE` bit cleared. That is one record update (both copies), completed and read back before the first write to `boot_Y` or `system_Y`.

### 5.4 TOPRGU scratch (TOPRGU at `0x10007000`)

What is known:
- **BL2 logs** both `NONRST_REG` (`0x10007020`) and `NONRST_REG2` (`0x10007024`) at startup [S].
- **Reboot mode.** BL2 uses bits [3:0] of `NONRST_REG2`: charger 1, recovery 2, bootloader 3 [S].
- **Survival.** **[P], Phase 2 Run 1 (section 3.8) and Phase 3 Run 1 (section 3.9):** `NONRST_REG` and `NONRST_REG2` [31:16] survive U-Boot's reset, a watchdog timeout, Linux `reboot -f`, `sysrq b` and a Linux panic, and are cleared by a power cut; `WDT_STA` reads 0 after every one of these resets (Q7). **`OD_STATE` [15:8] [P], Phase 3 PR C Bench Run 1 (PR #16, section 3.10):** in Run B, the `0xC0` that `reboot-mode-opendot` wrote on Linux `reboot -f` survived into the next U-Boot (`NONRST_REG2` `0xab5dc003`, [31:16] kept); in Run A, `sysrq b` left [15:8] at `0x00`, as an abnormal end should. A PSCI reset is still to measure with Q9 in Phase 4b [A].

Proposed `NONRST_REG2` layout [A]. Every write is a masked read-modify-write.

| Bits | Owner | Meaning |
|---|---|---|
| [3:0] | stock reboot mode | U-Boot clears it (E4) and does not act on it: BL2 leaves 3 there on its own, so `MANUAL` comes from `OD_STATE` `0xC1` (E7) |
| [7:4] | unknown | never touched |
| [15:8] | OpenDot `OD_STATE` | values below |
| [19:16] | OpenDot `FAIL_COUNT` | abnormal ends since the last clean end or healthy run. U-Boot increments it, saturating at 15; Linux only clears it to 0 after a locally healthy run (section 5.5) |
| [31:20] | unknown | never touched |

| `OD_STATE` | Written by | Meaning |
|---|---|---|
| `0x00` | power-on reset | clean |
| `0xC0` | Linux, orderly reboot | clean; after a NAND boot it arrives as `0xE0` (section 3.13) |
| `0xC1` | Linux, `reboot bootloader` | clean; requests `MANUAL` (M1) |
| `0xA1` / `0xB1` | Linux, `reboot try-a` / `try-b` | trial requested |
| `0xA2` / `0xB2` | U-Boot | booting the committed slot |
| `0xA3` / `0xB3` | U-Boot | trial in progress |
| `0xA4` / `0xB4` | U-Boot | fallback boot of the slot that is not the committed one |
| anything else | — | invalid; treated as `0x00` and logged |

**At reboot, Linux writes `OD_STATE` through the DT, with no `/dev/mem` and no kernel code.** A second `syscon-reboot-mode` node under the watchdog does it. That node is a DT change, so it gets a `reviewer`:

```dts
reboot-mode-opendot {
    compatible = "syscon-reboot-mode";
    offset = <0x24>;
    mask = <0xff00>;
    mode-normal = <0xc000>;
    mode-bootloader = <0xc100>;
    mode-recovery = <0xc000>;
    mode-charger = <0xc000>;
    mode-try-a = <0xa100>;
    mode-try-b = <0xb100>;
};
```

A panic or watchdog reset runs no reboot notifier, so `OD_STATE` keeps its boot-in-progress value. **An abnormal end is therefore detected without any NAND write.**

**Reboot mode 3 is not proof of `reboot bootloader` [P].** BL2 left 3 in [3:0] on every USB download boot so far, cold and warm (Phase 1 Run 2, Phase 2 Run 1, Phase 3 Run 1), and it may do the same on a NAND boot. Linux `reboot bootloader` writes 3 to [3:0] (echo64's `reboot-mode`) and `0xC1` to [15:8] (`reboot-mode-opendot`, `mode-bootloader = <0xc100>`), and a plain `reboot` writes `0xC0`, so neither [3:0] alone nor [3:0] with `0xC0` can tell them apart. U-Boot therefore takes `OD_STATE` `0xC1` alone as the request for `MANUAL` (E7). A 3 next to `0xC0` is a normal boot, and a 3 next to a boot-in-progress `OD_STATE` still counts as the abnormal end it is.

**An orderly end can read `0xE0` [P], Phase 5a (section 3.13).** After `reboot -f` from NAND-booted Linux, whose [3:0] is 0, `NONRST_REG2` arrives as `0x0000e003`: bit 13 is set on top of `0xC0`, likely by BL2's or the preloader's warm-reset path (not proven). `reboot bootloader` (`0x0000c103`) and a `reboot -f` from the USB-booted RAM flasher, whose [3:0] is 3 (`0x0000c003`), arrive without it. Design A is unaffected: `od_state_parse()` treats `0xE0` exactly like `0xC0` (`FAIL_COUNT` back to 0, not `MANUAL`), and only `0xC1` asks for `MANUAL`. Code and tests must not assert `OD_STATE == 0xC0`.

**Disabled until U-Boot enables them.** PR #14 ships `reboot-mode-opendot` and `bootstate` with `status = "disabled"`, so under the stock loader Linux never writes `NONRST_REG2` [19:8]. Mainline U-Boot's `ft_board_setup()` sets both to `okay` in the kernel DT, together with the `/chosen` properties (sections 3.10 and 5.6).

- **Only listed commands write.** `syscon-reboot-mode` writes nothing for a `reboot <arg>` whose argument is not listed (magic 0); a `reboot` without an argument counts as `normal`. An unlisted argument leaves the boot-in-progress `OD_STATE`, and U-Boot then counts the reboot as abnormal. OpenDot userspace therefore uses only the listed commands: the agent's reboot path rejects any other argument, and nothing else in the image passes one.
- **Emergency restart.** A panic and sysrq `b` (`echo b > /proc/sysrq-trigger`) go through `emergency_restart()`, which skips the reboot notifiers. OpenDot uses that on purpose where a failure must count (stage 1, section 5.5).

**Clearing `FAIL_COUNT` while Linux runs [A].** `syscon-reboot-mode` only writes at reboot. Clearing the counter after a healthy run (section 5.5) needs one more, narrow interface: `opendot-bootstate`, a small OpenDot kernel driver bound to an `opendot,bootstate` child of the watchdog node, next to `reboot-mode-opendot`. It uses the same syscon regmap and exposes one write-only sysfs attribute, `clear_fail_count`. Writing `1` runs `regmap_update_bits(map, 0x24, 0x000f0000, 0)`: bits [19:16] become 0, and `OD_STATE`, the reboot mode and the unknown bits stay as they are. It is kernel code and a DT change, so it gets a `reviewer`, and it is a Phase 3 prerequisite. `/dev/mem` is not used, because it would give root write access to every MMIO register (Q14).

### 5.5 U-Boot boot decision

The decision is a pure function, `od_decide(inputs) → outputs`, in the board code, so host tests can cover it exhaustively.

```
E0  el = CurrentEL; el == 3 → diagnostics only, no bootm
E1  watchdog on (15 s, the driver's cap); fed while U-Boot works
E2  r = NONRST_REG2; st = r[15:8]; fc = r[19:16]; log WDT_STA.
    r[3:0] (the stock reboot mode) is not an input of od_decide(): BL2 leaves 3 there on its own (E7)
E3  VolUp = I2C4 0x08 reg 0xF0, (v & 0x0c) == 0x08, three samples 20 ms apart.
    After debounce, poll every 100 ms. Only both volume keys released (mask 0x0c) before 5 s means SHORT.
    A read error, VolDown, a chord or release first seen at or after 5 s means no key request.
    VolUp alone still held through the deadline means LONG.
    Before any I2C4 access, the clock guard (section 3.8) must pass; otherwise there is no key request.
    No zero-length probe is sent (section 3.10)
E4  NONRST_REG2[3:0] = 0, never read first; done by the masked write of E8 (od_reg_compose()),
    so not at EL3 (E0) and not by ab-dryrun, which writes nothing (section 3.10)
E5  rec = read_record() → active X, flags, max_fail (1..7)
      no valid copy → X = A, only A BOOTABLE, max_fail = 3, reason "no-record"
E6  classify the previous boot; X is the committed slot, Y = other(X), S any slot;
    inc(fc) = (fc < 15) ? fc + 1 : 15, so the 4-bit field never wraps:
      st ∈ {00, C0, C1, invalid} → CLEAN, fc = 0
      st == S1               → CLEAN, fc = 0, trial_req = S
      st == X2               → ABNORMAL: the committed slot ended abnormally, fc = inc(fc)
      st == Y4               → ABNORMAL: the fallback slot ended abnormally (FALLBACK_FAIL), fc = inc(fc)
      st == X4 or Y2         → ABNORMAL: the record changed during that boot (a commit, then a crash), fc = inc(fc)
      st == Y3               → TRIAL_FAILED(Y), fc unchanged, reason "trial-failed"
      st == X3               → ABNORMAL: committed during its trial, then crashed, fc = inc(fc)
E7  choose (first match wins):
      M1 st == C1 or VolUp held ≥ 5 s → MANUAL: dev build prompt (+ boot-only fastboot), 30 s,
           then X (state X2). [3:0] is not read: BL2 leaves 3 there on its own (E2, section 5.4)
      M2 VolUp pressed < 5 s, Y BOOTABLE → TRY(Y), one-shot, reason "key"
      T1 trial_req = S, S BOOTABLE       → TRY(S)
      An ineligible request falls through to the next rule. E6 still consumes the request.
      FALLBACK_ALLOWED only governs automatic fallback, not an explicit trial.
      F1 fc ≥ 2 · max_fail            → BOTH_FAILING, reason "both-failing"; both slots have failed:
           dev build: prompt for 30 s (+ boot-only fastboot when built in), then as production
           production, if FALLBACK_ALLOWED and Y BOOTABLE: alternate, one slot per reset:
             the previous boot ran X → Y (state Y4); it ran Y → X (state X2)
           otherwise → X (state X2): there is nothing else to boot
      F2 fc ≥ max_fail, FALLBACK_ALLOWED, Y BOOTABLE → FALLBACK(Y), reason "fallback"
      N1 otherwise                    → NORMAL(X)
E8  write OD_STATE before any load: TRY(S) → S3, FALLBACK → Y4, BOTH_FAILING → X2 or Y4 as chosen,
    NORMAL and MANUAL → X2; write fc
E9  read all of boot_<slot> → 0x48200000; check the FIT: the configuration default names, at least one hash on
    its kernel, fdt and (when present) ramdisk, every one of those hashes verified, their addresses and sizes,
    no loadables, no data outside fdt_totalsize, and fit_config_verify(); record that configuration's name for E11:
    in the production build the default configuration's signature, required = "conf" (fit-signatures.md);
    the development build has no key, so it passes. Each slot is loaded at most once per boot; before each further
    load, OD_STATE is written again, so the slot that boots stays inside the counted loop of E6:
      a failure in TRY → X in the same boot, reason "trial-load-failed", state X2
      a failure of X (NORMAL, MANUAL, BOTH_FAILING) → Y in the same boot if BOOTABLE, reason "fallback", state Y4
      a failure of Y chosen by FALLBACK or BOTH_FAILING → X in the same boot, reason "fallback-load-failed",
        state X2; X has failed max_fail times, but it is the only slot left that may still boot
      a failure of both slots in the same boot, or of X with Y not BOOTABLE → STOP: U-Boot stays at
        its prompt, where it services the watchdog; only a power cycle, UART or USB gets out.
        Since PR #17 this is the only failure that parks: an opendot_boot that returns after a slot loaded
        runs the "; reset" of Design A's bootcmd instead (section 3.11)
E10 /chosen fixups and reboot-mode-opendot and bootstate set to okay (section 5.6)
E11 watchdog at its maximum; opendot_boot: SHA-256 of the FIT in RAM for /chosen; bootm 0x48200000#<the configuration E9 verified>; if bootm loaded
    anything else, the fixup of E10 fails and U-Boot resets (fit-signatures.md, section 1.1)
```

**Watchdog hand-off [A].** U-Boot's driver caps the timeout at 15,984 ms, while the hardware maximum is about 31 s (Linux's `mtk_wdt` uses 31). Phase 1 measures the time from `bootm` until the kernel's watchdog driver probes. **[P], Phase 3 Run 1 (section 3.9):** `mtk_wdt` probes at 0.6187 s of kernel time, about 2 s after `fastboot boot` started the kernel, so the cap stays.
- If that time is under 10 s, keep the cap.
- Otherwise, a patch lets U-Boot program the hardware maximum.

**Linux side.** The kernel forces its own command line, so these are kernel config options:
- `CONFIG_WATCHDOG_HANDLE_BOOT_ENABLED=y`, `CONFIG_WATCHDOG_OPEN_TIMEOUT=120`, `CONFIG_WATCHDOG_NOWAYOUT=y`, `CONFIG_MAGIC_SYSRQ=y`. `linux.fragment` sets the first three, and `post-image.sh` refuses any build without them.
- **What 0 means.** `watchdog_set_open_deadline()` in `drivers/watchdog/watchdog_dev.c` of 6.12.120 turns `open_timeout` = 0 into the deadline `KTIME_MAX`: the kernel feeds a watchdog that was already running at probe for ever, until userspace opens it. 0 is Kconfig's default, and every `Image` built before this change has it. A kernel that hangs before `/init` starts the supervisor, while its timers still run, was then never reset.
- **What 120 means.** The deadline is set once, when `mtk_wdt` registers; writing `/sys/module/watchdog/parameters/open_timeout` later does not move it. The kernel nominally pings every 15.5 s (half of the driver's 31 s maximum) and puts the last ping 31 s before the deadline, so 120 s gives pings up to 89 s after the probe and none later. The first open ends this phase for good: opening a timer that already runs pings it once, without calling the driver's start method, and from then on the kernel feeds nothing more. Under `NOWAYOUT`, closing the descriptor, including by the death of its owner, cannot stop the timer, but `watchdog_release()` sends one last ping, which reloads the timer at the close and not at the opener's last feed. No ping follows it, so a dead opener does not keep the timer alive. An opener that is only stopped sends no such ping.

| Phase | Who feeds | Expected longest time without progress before a reset (nominal, with the requested timeouts) |
|---|---|---|
| U-Boot's jump to the probe of `mtk_wdt` (0.62 s of kernel time on the test unit) | nobody | U-Boot's requested 15 s |
| Probe to the first open of `/dev/watchdog` (`/init` ran at 1.04 s on the test unit) | the kernel, nominally every 15.5 s, last at 89 s | expected about 105 to 121 s after the probe; a kernel whose timers are dead: 16 to 32 s after the last ping |
| Stage 1 and the start of the services | `opendot-watchdogd`, at each check (every 5 s plus the time a check takes) | feeding stops at the first check that is at or after 180 s of uptime and at least 60 s after the last check that found `L` true (so at or after 180 s if `L` never held), then the timeout (30 s requested, not measured) |
| Running system | `opendot-watchdogd` while `L` holds | 60 s of tolerance counted from the last check that found `L` true (after the 180 s grace), then the timeout; a later check that finds `L` true feeds again unless an expiry was latched; in a trial, feeding stops at the first check at or after 300 s without `R`, or at or after 900 s without a commit, then the timeout |
| RAM diagnostics | their `/init`, every 5 s | `--deadman` seconds, or no limit without it; a dead loop: 32 s |

- **Requested and nominal times.** The 30 s is what `opendot-watchdogd` requests with `WDIOC_SETTIMEOUT`; it logs the value the driver kept, or that the driver refused to set it. The reset follows the last feed that was sent, not the check that stops the feeding. What the TOPRGU counts after U-Boot hands over a running timer is not measured. In the [isolated test](watchdog-restart.md#time-available-for-shutdown) the timer is already running with IRQ and DUAL clear, and a request for 30 s then writes 960 counts, a single 15 s period at 64 Hz, although Linux reports a 15 s pretimeout; that test compares register values only. The handover mode and the length field width of the pinned U-Boot driver still have to be checked on a recoverable bench before any time here is relied on. The hardware observations of a reset after the feeding stopped are those of section 3.16, on one unit: a reset about 30 s after the last feed of a stopped supervisor (R3) and at about 320 s of uptime for unconfirmed trials (R2). The times in this section are expectations, not guaranteed maxima.
- **Restarts.** None of these times covers a restart through the kernel. In 6.12.120 `mtk_wdt` requests `watchdog_stop_on_reboot`, and the watchdog core's reboot notifier can clear the hardware enable bit on `SYS_RESTART` even under `NOWAYOUT`, so a shutdown that stalls after that point has no proven automatic recovery, whatever the times above say (see "Shutdown stalls" below and [watchdog-restart.md](watchdog-restart.md)).
- **Reserves.** `/init` opens the watchdog about 0.4 s after the probe, against 105 s at the least. The 105 to 121 s come from the source, not from a measurement: the DTS gives `mtk_wdt` an interrupt, so it programs a length of 31 − 15 = 16 s, and the reset comes after one such period or, if BL2 left the dual mode on, after two. One period leaves only 0.5 s between a 15.5 s ping and the 16 s length; that margin is the driver's, not this option's.
- **What it does not cover.** The kernel feeds only a watchdog that runs at the probe. Mainline U-Boot starts it; whether Amazon's loader does is not known, and if it does not, nothing guards `echo1` until stage 1 opens the device.
- **Check.** `stage1/check-watchdog.sh`, called by `post-image.sh` for every slot policy, needs exactly these lines in the kernel's `.config`, no `CONFIG_BOOT_CONFIG`, `CONFIG_CMDLINE_FORCE=y` and no `watchdog.*` or `mtk_wdt.*` parameter in the forced command line. It then reads `open_timeout` (120) and `handle_boot_enabled` (1) from the `Image` at their `System.map` addresses, so an old kernel under a new `.config` fails too. There is no switch to skip it.
- **Tests.** `tools/test-watchdog-handover.sh` (CI job `watchdog-handover`) feeds the check broken configs, command lines and images, runs the RAM `/init` in `bwrap` with and without a 900 s deadman (its sleeps shortened) and starts the supervisor without a watchdog, with closed standard descriptors, and through a real `switch_root` in its own namespaces, where `/dev/null` refuses every keepalive. `bootctl/tests/supervisor.rs` runs the supervisor's real source with a replaced clock, watchdog and interface against the real commit code. None of them runs a kernel or a TOPRGU: the reset times above still need the bench, with a kernel whose `/init` never opens the watchdog.
- **RAM FITs.** A FIT made by an older `make-ram-linux-fit.sh` around a new `Image` is expected to reset at about 105 to 121 s after the probe (from the source, not measured), whatever its deadman. Build it again.

**Design A prerequisites, in place before Phase 3.** echo64's `stage1-init.sh` starts BusyBox `watchdog -T 30 -t 10` unconditionally, that feeder survives `switch_root` ([Buildroot](buildroot.md)), and its rescue path is an endless shell. As they are, an agent crash or a stage-1 rescue shell would keep the watchdog fed forever and never roll back. OpenDot replaces both:
- **Health-gated watchdog.** Stage 1 starts no other feeder, and `S01watchdog` goes.
  - Until userspace opens `/dev/watchdog`, the kernel feeds it for at most `WATCHDOG_OPEN_TIMEOUT` = 120 s. That is the bounded startup grace window.
  - The health supervisor opens `/dev/watchdog` within that window: today stage 1's `opendot-watchdogd`, later the agent. Under `NOWAYOUT`, closing it, crashing or being stopped does not stop the watchdog.
  - It feeds the watchdog only while the board is alive (the predicates below). A lost association, a lost lease or a router outage alone does not stop the feeding, so an access-point outage never counts as a slot failure (issue #15).
  - In a trial, it also stops feeding when the reachability deadline below passes without a remote confirmation, or the commit deadline without a commit.
- **Stage-1 failure resets at once.** The endless rescue shell goes. When the slot handoff is invalid, `system_X` does not match the kernel's manifest, or a mount or `switch_root` fails, stage 1 logs to the console and to pstore, then runs `echo b > /proc/sysrq-trigger`. That is an emergency restart without reboot notifiers, so `OD_STATE` keeps `X2`, `S3` or `Y4` and the failure counts in E6. A plain `reboot -f` would run the notifier, write `C0` and turn the failure into a clean end: a committed slot with a broken `system_X` would then boot again forever. So if the sysrq does nothing, `/init` exits instead and the kernel's panic resets the board, also without notifiers. Development builds may keep the rescue shell for at most 120 s before the same reset.

**Health predicates.** The supervisor evaluates them every 5 s, from `/proc`, `/sys` and the interface ioctls; none of them asks Home Assistant or the router:
- **Alive (`L`)**, which feeds the watchdog: `wlan0` exists, a `wpa_supplicant` and a `udhcpc` process are running, and something listens on TCP port 22. Each of these is a process or device on the board, so an access point that is down, out of range or refusing the key leaves `L` true. A check feeds when the uptime is under 180 s (grace, services starting), or `L` holds in that check, or the last check that found `L` true is less than 60 s old (tolerance, a restart of one daemon). An expiry latched by a trial deadline overrides all three. When none applies, the supervisor stops feeding and the watchdog resets the board after its timeout (30 s requested, not measured on hardware) as an abnormal end. The tolerance runs from the last healthy check, not from the end of the grace, and it is not latched: a check that finds `L` true again feeds again, which helps only if the timer has not run out meanwhile.
- **Network (`N`)**: `L`, plus `wlan0` up with carrier, an IPv4 address and a default route on `wlan0`. This is the check `opendot-watchdogd` used for feeding before issue #15. It sends no packet, so it does not show that anything beyond the board answers.
- **Confirmed (`R`)**, which only a trial needs: a remote confirmation in this boot, latched the first time it is seen, if that is before the deadline below. The supervisor opens the running system through `/proc/1/root`. It requires `run` and `opendot` to be directories on tmpfs and accepts only an empty regular file named `reachable` with a single hard link. It follows no symbolic links below that root. The Mac creates it as root over SSH with Jakub's key, with `mkdir -p /run/opendot && : > /run/opendot/reachable`, after it has checked `/chosen`. An SSH login that succeeds proves what a local check cannot see: the board is on the address the Mac uses, the network routes to it, `dropbear` accepts the key, and root has a working shell. The file proves that only as long as nothing on the board creates it by itself: every daemon here runs as root, so the image under trial could confirm itself. Nothing in the image may create or name that file except this supervisor, which only reads it, and `post-image.sh` fails the build when any file of the rootfs names `opendot/reachable`; a confirmation by the agent on a Home Assistant API session would prove a different thing (Home Assistant reaches the agent, not that SSH works) and needs its own design before it counts. `/run` and the overlay's upper layer are tmpfs, and stage 1 removes any `run/opendot/reachable` the image might carry before `switch_root`, so a confirmation never survives a reboot. The supervisor still runs in stage 1's root after `switch_root`; it opens the file through its `/proc` descriptor as `1/root/run/opendot/reachable`, which resolves in PID 1's root.

**Supervisor report.** After each check the supervisor publishes what it found and did, for the commit of a trial. `/run/opendot/supervisor` in the running system is replaced by a rename, so a reader sees a whole report or none. It has these 17 lines, times in seconds of uptime with two decimals:

| Line | Meaning |
|---|---|
| `format 2` | |
| `boot-id UUID`, `slot a\|b`, `trial 0\|1` | the boot, from the kernel and `/chosen` |
| `checked T` | when the check started, so everything below is at least that new |
| `alive 0\|1`, `network 0\|1` | `L` and `N` in this check, without any tolerance |
| `feed 0\|1` | the supervisor meant to feed: not expired, and in the 180 s grace, or alive, or within 60 s of the last alive check |
| `keepalive none\|ok\|failed` | what `WDIOC_KEEPALIVE` returned in this check; `none` when it did not feed |
| `keepalive-failures N`, `fed T\|never` | failed keepalives since the supervisor started, and the last accepted one |
| `deadline 300`, `confirmed T\|never` | the deadline for `R`, and when it was latched |
| `commit-deadline 900\|none`, `committed T\|never` | the deadline for the commit, `none` in a boot without one, and when `bootctl` reported a finished commit |
| `expired 0\|1` | one of the two deadlines passed without its event, so the supervisor feeds no more |
| `end` | |

- **It cannot hold the feeding up.** A second process, `opendot-report`, writes the file. The supervisor hands it each report through a pipe with a non-blocking write and drops the report when the pipe is full. A stuck or dead writer leaves an old report, which `bootctl` refuses after 15 s. The writer does not hold the watchdog's descriptor.
- **It answers a commit itself.** The file says nothing about the time after its check, so `bootctl` also asks the supervisor directly, right before its first write. The supervisor binds the abstract Unix datagram socket `opendot/supervisor`. A request is exactly `check ` or `committed ` and 64 lowercase hexadecimal digits, sent from a named socket. At the start of a regular check the supervisor takes at most 16 waiting requests and keeps the last valid one for the answer; a `committed` counts even when another request follows it; after that check, its keepalive and the hand-over of the report, it answers once with `reply `, the same digits, a line feed and the 17 lines above. Reading and answering never wait, a request causes no check and no keepalive, and nothing is answered outside the 5 s rhythm. The socket is an abstract name, so it needs no file system. The writer process closes it, so it goes with the supervisor. If it cannot be bound, the supervisor logs `cannot answer a commit in this boot: errno N` and feeds as always.
- **RAM only.** The writer goes through `/proc/1/root` like the check of `R`, and writes only when `run` and `run/opendot` there are directories on a tmpfs, not symbolic links. Between `switch_root` and the mount of `/run` there is no report.
- **No report** comes from a boot without a valid `opendot,slot`, `opendot,trial` and `boot_id`, so none under the stock loader; that is logged, and the feeding rules are the same. When the supervisor ends, the writer removes the report.
- **A failed keepalive** is logged (`the watchdog refused a keepalive: errno N`, then the state `the watchdog refuses to be fed`). The supervisor keeps trying, and the hardware timer decides about the reset as before.

**Which boots are trials.** `/chosen/opendot,trial` = 1 is a trial, and = 0 a committed or fallback boot. When the property is absent or not one 32-bit cell of 0 or 1, the boot is treated as a trial; when `/chosen/opendot,slot` is present but `opendot,trial` is not valid, which OpenDot U-Boot never produces, the supervisor logs a warning, because there an unconfirmed reset would count as `X2`. The proposed vendor-loader boot has no trial property. A reset into TECHO5 remains an expectation.

**Every boot:**
- **Feeding follows `L`.** A committed or fallback boot is not reset for being unreachable. From the board, a router or access-point outage and an address nobody can reach look the same, and a committed slot that restarted for every router outage could loop for as long as the router is down. The restart request below follows a local loss of `N` after it held once in the boot and does not measure reachability. The feeding itself needs no remote connectivity. A slot can be committed without a trial, for example by a flasher, and even one that passed a trial earlier is not promised to be reachable now.
- **A long network loss can cause a restart request.** One check with `N` true arms the rule for the rest of the boot. That sample comes from local flags and sends no packet, so it is not proof of connectivity. A later check with `N` false starts a timer and any check with `N` true cancels it. When the timer reaches `NET_LOST` = 3600 s and the feed policy of that check is true, the supervisor logs it, calls `sync()` and then `reboot(2)` with `LINUX_REBOOT_CMD_RESTART`. A failed keepalive in that check does not stop the request. A check whose feed policy is false makes none and the timer keeps running. The first later check with a true policy makes the request, unless a check with `N` true has cancelled the timer before then. The call comes from the supervisor itself and not from init, so no shutdown script runs, and the supervisor issues no keepalive while `sync` and the call block. The call runs the reboot notifiers, so `reboot-mode-opendot` writes `C0`, a clean end. If the restart completes, E6 sets `FAIL_COUNT` to 0 whatever it was, including a count of 2 from earlier abnormal ends, and this needs no 600 s run of `N`. The next boot normally selects the committed slot. On a fallback boot that is the committed X and not the running Y, and X can fail again. The restart gives no guarantee that the network returns. The same notifier path can stop the watchdog timer first (see "Shutdown stalls" below).
- **What the restart rule covers.** It can catch a Wi-Fi firmware or driver hang that removes the link flags, the address or the default route while `wlan0`, `wpa_supplicant` and `udhcpc` stay. A hang that leaves the flags, the address and the route in place keeps `N` true and is not caught. A boot where `N` never held makes no request, however long the loss lasts. After a completed restart `N` has not held yet, so a router that stays down causes no further request until `N` has held again, and the completed restart gives no guarantee that connectivity returns. Each request needs its own 3600 s of loss, which bounds repetition but does not promise one restart per outage, because one later check with `N` true re-arms the rule.
- **Refused restart.** If the restart syscall returns an error, the supervisor logs the errno and continues checking local liveness. It waits another 3600 seconds from the return before repeating the sync and restart request, and the repeat also needs a true feed policy in that check. A check with `N` true cancels that timer. A later loss starts a full new interval. Only a completed restart begins a boot with no prior connectivity.
- **Shutdown stalls.** The retry rule requires the syscall to return. In Linux 6.12.120, `mtk_wdt` requests `watchdog_stop_on_reboot`. The watchdog core's reboot notifier can clear the hardware enable bit on `SYS_RESTART` before `device_shutdown()`, even with `CONFIG_WATCHDOG_NOWAYOUT`. A stall after this point has no proven automatic recovery. Do not rely on the userspace watchdog timeout for this case. No such stall has been demonstrated on the board. The [isolated ARM64 test](watchdog-restart.md) compares the notifier policy and slot requests with a candidate patch.
- **A long run with `N` clears `FAIL_COUNT`.** Once every check over `CLEAR_AFTER` = 600 s has found `N` true (on a trial also after `R`), and `/chosen/opendot,fail-count` was not 0 at the start, the supervisor writes `1` to `clear_fail_count` (section 5.4). It writes once per boot and tries again at the next check only if the write failed. This clear is separate from the reset to 0 that E6 applies after a clean end. A slot that reaches the network and then dies within 10 minutes, boot after boot, therefore still counts up to a fallback. `OD_STATE` stays as U-Boot wrote it (`X2`, `S3` or `Y4`), so a crash after a cleared run counts from 0 to 1, not from a stale count; isolated crashes far apart never add up to a fallback. During an access-point outage that starts before the 600 s have passed the count is not cleared, so a slot that really crashes again and again while the access point is down still falls back after `max_fail` crashes. Only this clear and the clean ends of E6 reset the count. Home Assistant is not part of this check.
- **Repair.** Design A calls for comparing the two copies and repairing a stale one after every boot, including fallback. The installed agent has no record writer.

**Trial boot:**
- **Reachability deadline.** `R` must be seen before `TRIAL_DEADLINE` = 300 s of boot (`CLOCK_BOOTTIME`): 299.99 s is in time, 300.00 s is too late. The supervisor takes the time after it has looked for the file, so a check that was held up past the deadline does not confirm, even when the file was made earlier; to be sure of being seen, the file must exist at least one check interval (5 s plus the time a check takes) before the deadline. Until then the supervisor feeds on `L` as on any boot. If the deadline passes without a confirmation, the first check that finds it passed logs `trial not confirmed by 300 s, not feeding` and stops feeding for good; the hardware timer then resets the board when its timeout runs out (30 s requested, not measured on hardware, see above), `OD_STATE` is still `Y3`, and U-Boot boots X with reason `trial-failed` and an unchanged `FAIL_COUNT` (E6). Once `R` is seen, this deadline is gone for the rest of the boot, feeding follows `L`, and the next one applies. The 180 s grace lies inside the deadline. No time back to X is guaranteed: it depends on the last feed before the expiring check, on the timeout the hardware really has and on the reset and U-Boot passes; unconfirmed trials on the test unit reset at about 320 s of uptime (section 3.16, R2, three runs), which is an observation, not a bound. The kernel's 120 s open timeout plays no part, because stage 1 opens the watchdog first.
- **Commit deadline.** `R` alone does not keep a trial running. `COMMIT_DEADLINE` = 900 s of boot (`CLOCK_BOOTTIME`) ends every trial listed under "Which boots have it" that has been confirmed and is not committed by the check that first finds 900 s passed, whatever the reason: no signature, a lost link, an access-point outage after `R`, a failed keepalive that forbids the commit, a dead report writer or a dead updater. The supervisor decides alone, from its own clock. That check logs `trial not committed by 900 s, not feeding` and stops feeding for good; the expiry is latched and never reverses. The hardware timer then resets the board when its timeout runs out (30 s requested, not measured on hardware, see above), so no reset time is promised.
  - **What lifts it.** After a commit, with both copies written, read back and equal, `bootctl` sends `committed`. The supervisor takes it only after `R`. A `committed` request that the supervisor takes at the start of the check that would first expire the trial still counts, because the check handles it before it compares the clock with 900 s; one that only reaches a later check does not. Once expiry is latched, later messages cannot restore feeding, and nothing else can: only a new boot ends it. On acceptance the supervisor logs `committed at N s`, and from then on feeds as in a committed boot. The record is not read by the supervisor; like `R`, the message is as trustworthy as the processes on the board, which all run as root.
  - **What boots after it.** U-Boot decides from the record and takes the newest valid copy (the higher `seq`, LEB 0 on a tie); a torn copy fails its CRC and is ignored. Neither copy changed: X, reason `trial-failed`, `FAIL_COUNT` unchanged. At least one whole new copy, even when the other one is still old: Y as the committed slot, reason `normal`, `FAIL_COUNT` + 1 like any abnormal end, whether or not `committed` reached the supervisor; `repair` still has to make the second copy equal. The next boot is not a trial, so there is no second deadline and no loop, and nothing starts the trial again by itself.
  - **The record can still be cut.** `bootctl` refuses to change the first copy when its last check before that change, made after the supervisor's live reply and the local probe, shows more than 840 s of uptime (`COMMIT_RESERVE` = 60 s before the 900 s; `TooLittleTime`). That gate is on the start of the first change only. It does not say when the first or the second write happens or ends: the process can be paused between the check and the write, and each copy needs its own write and readback before `committed` is sent. A write that is still running when the watchdog resets the board, after the supervisor has stopped feeding, is cut as by a power cut, and the copies are then old and old, new and old, or new and new. A `committed` message sent after the expiry does not lift it. The design assumes that one LEB change (`UBI_IOCEBCH`) is atomic, so that each copy holds either the old or the new 4096 bytes. That has only been simulated, on host stores that return an error at a chosen operation or cut a file at a chosen byte, and on a synthetic NAND in a QEMU guest that loses no power during an operation; it has not been tried on the real NAND with power cuts ([bootctl](bootctl.md#simulation-is-not-a-power-cut-test)). With one new and one old copy U-Boot boots Y, not X, as described above.
  - **Which boots have it.** The 900 s deadline applies to boots with `opendot,trial` = 1, except the reason `key`. A key trial can never be committed and belongs to the person who pressed the button; like a boot under the stock loader, which has no valid `opendot,trial` and no commit, it is treated as a trial and has only the 300 s deadline. Committed and fallback boots have neither.
- **Commit** only after `R`. The design's commit is one record update made in the confirmed trial boot itself, while `/chosen` still says `opendot,slot` = Y and `opendot,trial` = 1 (section 5.3, both copies): `active = Y`, both slots `BOOTABLE`. The Linux side also requires a fresh supervisor report, an answer of the running supervisor (above) and a signed confirmation of exactly this trial and build, which `R` does not replace ([`bootctl`](bootctl.md), "Remote confirmation"). The [UBI backend](bootctl.md#device-health-before-a-write) only opens synthetic NAND in the lab. The image has no installed slot writer. On the USB test unit the commit was a flasher session in a later boot. That is the exception: the session is run only when the trial boot's log shows `R` (`confirmed`) and the trial stayed up past 300 s, and the flasher checks that `system_Y` and `boot_Y` still hold the trialed images. Such a trial ends at 900 s by itself, so its log is read before that or from the pstore of the next boot.
- **No commit:** an orderly reboot (`C0`, the record still says X), one of the deadlines above, or any abnormal end (`Y3`) brings back X, as long as no whole new copy of the record was written (see "What boots after it").
- **Access-point outage during a trial:** without `R` the trial ends at 300 s and X boots. After `R` and without a commit it ends at 900 s: X boots if neither copy of the record changed, but Y boots as the committed slot if at least one whole new copy was written before the reset (see "What boots after it"). The outage alone does not decide which.
- **Vol+ (M2)** starts a key trial of Y only if Y is marked BOOTABLE and Vol+ was released before 5 s; it lasts until the next reset. It needs `R` before 300 s like any trial and has no 900 s commit deadline, because it can never be committed. Without `R` the supervisor stops feeding and the board resets with `OD_STATE` still `Y3`. That boot returns to X, reason `trial-failed`, only when nothing overrides it: Vol+ is not pressed, and `FAIL_COUNT`, which a `Y3` end leaves unchanged, is below `max_fail` (from `max_fail` on, F1 or F2 can send the boot to Y or into `both-failing` instead). A Vol+ held continuously for 5 s selects MANUAL (M1), not a key trial. A short press at that reset picks Y again, because M2 is checked before T1 and the fallback rules and does not look at the previous boot, so a repeated short press can override `trial-failed` on every reset. It does not help when the cause is in `userdata` (stage 1 copies the same Wi-Fi settings and keys into either slot). A committed slot that runs but cannot be reached is left to fixing the network, or to physical recovery, currently unavailable on the bench; on `echo1` under the stock loader the case does not arise, because OpenDot never becomes the default there.

**After a fallback boot (`opendot,boot-reason` = `fallback`, or `both-failing` on slot Y):**
- Linux runs slot Y, the older image, normally, and clears `FAIL_COUNT` once `N` has held for 600 s, as on every boot.
- The agent reports the state to Home Assistant (boot reason, booted and committed slot, fail count) and logs it.
- It never changes the record's logical content or its `seq` by itself: there is no auto-commit of Y. Committing Y, or installing a fixed X, is an operator or updater action. Design A's stale-copy repair of every boot (not installed, see "Repair" above) would copy the newest valid copy over an invalid or older one with `UBI_IOCEBCH`, so both copies end with identical content and the same `seq`.
- Until then, the record still says X. The next orderly reboot (`C0`) boots X again, and if X still fails, `max_fail` abnormal ends bring the device back to Y. A crash of Y after its healthy run counts from 0, so the next boot also tries X. The device keeps cycling this way, and keeps reporting it, until the operator acts.

### 5.6 `/chosen` handoff under `CONFIG_CMDLINE_FORCE=y`

The kernel ignores U-Boot's `bootargs` for `/proc/cmdline`. U-Boot still writes `/chosen/bootargs` into the FDT, though, and `stage1-init.sh` reads `androidboot.slot_suffix` from `/sys/firmware/devicetree/base/chosen/bootargs` [S]. U-Boot therefore sets both of the following.

- **In `bootargs`:** `androidboot.slot_suffix=_a` or `_b`. Stage 1 takes the slot from `opendot,slot` and resets if the two disagree.
- **Boot state nodes:** `ft_board_setup()` first sets `reboot-mode-opendot` and `bootstate` under `/soc/watchdog@10007000` to `okay` when they exist (section 3.10).
- **`/chosen` properties** (`ft_board_setup()`):
  - `opendot,slot = "a" | "b"`;
  - `opendot,boot-reason = "normal" | "trial" | "key" | "trial-failed" | "trial-load-failed" | "fallback" | "fallback-load-failed" | "manual" | "both-failing" | "no-record"`;
  - stage 1 starts a system only when `opendot,slot` and `opendot,trial` are both present and valid; it has no default slot except in the development build for the stock loader ([Buildroot](buildroot.md), "System binding");
  - `opendot,trial = <0|1>`, `opendot,fail-count = <fc>`, `opendot,record-seq = <seq>`;
  - `opendot,uboot = "<version>"`;
  - `opendot,el = <EL>` and `opendot,cntfrq = <Hz>`, the exception level U-Boot ran at and its `CNTFRQ_EL0` (section 3.11; also in `phase3-ram-linux`);
  - **Required, implemented in commit `63a902e`, which is merged, and deployed nowhere:** `opendot,fit-sha256 = [32 bytes]`, the SHA-256 of the FIT this boot runs, over the first `fdt_totalsize` bytes of the copy in RAM that E9 accepted. That commit reports sandbox tests only; its time on the Cortex-A53 and the feeding of the MT8519 watchdog meanwhile are not shown. Linux cannot commit a trial without it ([`bootctl`](bootctl.md), "Identity of the running system"). The contract:
    - 32 raw bytes over the first `fdt_totalsize(fit)` bytes of the copy in RAM that was checked and is booted, taken after E9 accepted it and before `bootm` changes anything; never a second read of `boot_X`;
    - the FIT keeps all its data inside `fdt_totalsize`; U-Boot refuses one with external data, because the hash would not cover it;
    - the hash is of the whole FIT, so the configuration that boots must be the one that was verified;
    - U-Boot writes the property on every NAND boot, replaces one the DTB brings, and stops that boot attempt when it cannot compute or write it. `post-image.sh` refuses a DTB with any `opendot,*` property in `/chosen` (`check-chosen.sh`, [Buildroot](buildroot.md));
    - RAM boots, diagnostics and a manual `bootm` never have it;
    - it is a measurement, not a proof of origin ([fit-signatures.md, section 1.2](fit-signatures.md#12-the-identity-of-the-fit-that-boots)). That the FIT is genuine follows only from its signature (PR #24).
- Watchdog settings such as `nowayout` are kernel config, never boot arguments.

### 5.7 Failure modes

| Failure | What happens | Result |
|---|---|---|
| Trial kernel panics | `panic=5` resets; `OD_STATE` is `Y3` | X boots, reason `trial-failed`; the panic log is in pstore |
| Kernel hangs before its watchdog driver probes | U-Boot's hardware watchdog fires | same |
| Userspace never opens the watchdog | the kernel stops feeding after the 120 s open timeout (a reset expected at about 105 to 121 s, from the source and not measured, section 5.5) | same |
| Trial up and locally alive, but nobody can reach it or log in (wrong address, routing, rejected key, broken `dropbear` or shell) | no remote confirmation seen before 300.00 s; the first check at or after that stops the feeding for good, and the hardware timer resets the board when its timeout runs out (30 s requested, not measured on hardware); `OD_STATE` is `Y3` | X, reason `trial-failed`, `FAIL_COUNT` unchanged |
| Trial confirmed, then never committed | no `committed` message taken by the check that first finds 900 s passed (one taken in that check still counts, a later one does not); the supervisor stops feeding for good, and the hardware timer resets the board when its timeout runs out (30 s requested, not measured on hardware); an orderly reboot before that writes `C0`, and with the shipped `mtk_wdt` it can stop the timer first (section 5.5, "Shutdown stalls") | X, or Y when a whole new copy of the record was written before the reset (rows below) |
| Updater dies after writing and verifying only one new copy | The supervisor still needs the message. A restarted updater must repair the stale copy before settlement. Otherwise the trial expires. | Y on watchdog reset because the newer valid copy wins. Verified with synthetic NAND and simulated reset state only. |
| Trial committed, but the updater dies before its message | as above, or a restarted updater sends it (`settle_trial`) before the expiry is latched; afterwards nothing lifts it | Y, reason `normal`, `FAIL_COUNT` + 1 once, or no reset at all |
| Access point or router down during a trial | no confirmation by 300 s, or after `R` no commit by 900 s | X in the first case. In the second, X if neither copy of the record changed and Y if a whole new copy was written first (rows above); the outage alone does not decide |
| Access point or router down for any time on a committed or fallback boot | `L` still holds, so the watchdog is fed without any remote connectivity. A `FAIL_COUNT` that is still set stays set until `N` has held for 600 s or a completed orderly restart resets it | no abnormal reset caused by the outage and no fallback. If `N` held earlier in the boot and stays lost for 3600 s, a restart request follows (row below) and a long outage can see more than one. If `N` never held in the boot there is none. Reachable again when the network returns |
| Home Assistant down for hours or days | `N` still holds, so each run clears a set `FAIL_COUNT` after 600 s; HA plays no part in the trial confirmation while the Mac confirms over SSH | no spurious fallback; the committed slot keeps booting |
| Committed slot alive but unreachable (for example, `userdata` credentials changed after the slot was committed) | not detected on purpose (it looks like a router outage) | stays up; fix the network or the credentials; USB on the test unit. Does not arise on `echo1` under the stock loader |
| The kernel refuses the orderly restart request | keep feeding while healthy and wait another 3600 s from the return of the call, then repeat only if `N` stayed lost and the feed policy is true | no restart loop every five seconds, no forced slot failure |
| Wi-Fi firmware or driver hangs, the daemons stay up and `N` is lost after it held once | `L` holds and `N` is false. After 3600 s the supervisor syncs and requests a restart (`C0` if it completes). A hang that keeps the flags, address and route leaves `N` true and causes none | the next boot normally selects the committed slot, which on a fallback boot is X and not the running Y, and it can fail again. The completed restart is not counted and `FAIL_COUNT` is 0 whatever it was, even without 600 s of `N`. It does not promise that the network returns. After a completed restart no further request until `N` has held again, so one restart per outage is not guaranteed. The restart notifier of `mtk_wdt` can stop the timer first, so a stalled shutdown has no proven recovery (section 5.5, "Shutdown stalls") |
| Committed slot reaches the network, then dies within 10 minutes, every boot | `N` never holds for 600 s, so `FAIL_COUNT` is not cleared | fallback after `max_fail` boots |
| `wpa_supplicant` or `udhcpc` dies, or nothing listens on port 22 (for example `dropbear` died), and it stays so | no check finds `L` true for 60 s and the 180 s grace is over; no feeding, and the timer runs out (30 s requested, not measured) | abnormal end: `X2` → fc + 1, `Y3` → X |
| Missing, invalid or contradictory slot or trial flag in `/chosen` | stage 1 resets at once through sysrq `b` before it attaches UBI | as the two rows below |
| `system_X` is not the SquashFS the kernel was built with, or cannot be read in full | stage 1 resets at once through sysrq `b` before it mounts it | as the two rows below |
| Stage-1 mount or `switch_root` failure in a trial (empty or corrupt `system_Y`) | stage 1 resets at once through sysrq `b`; `OD_STATE` stays `Y3` | X, reason `trial-failed` |
| Stage-1 mount or `switch_root` failure in a committed boot (corrupt `system_X`) | the same reset; `OD_STATE` stays `X2`, so fc goes up | Y after `max_fail` boots, if `FALLBACK_ALLOWED` and Y `BOOTABLE` |
| `opendot-watchdogd` (the health supervisor) is killed or crashes | its descriptor closes; under `NOWAYOUT` the timer keeps running, and `watchdog_release()` sends one last ping, so the reset follows the close by one timeout (30 s requested, not measured) | counted as abnormal: `X2` → fc + 1; in a trial `Y3` → X |
| `opendot-watchdogd` is stopped or hangs without closing the watchdog | no closing ping, so the reset follows the last feed by one timeout | the same |
| The agent crashes or hangs by itself | not a health predicate: `L` looks only at `wlan0`, `wpa_supplicant`, `udhcpc` and port 22, so feeding goes on; in a trial a dead updater matters only through the 300 s and 900 s deadlines | no reset unless `L` fails or a deadline expires; not a slot failure by itself |
| Cold power loss during a trial | power-on reset clears the scratch [A] | X; the agent reports "trial not committed" |
| Power loss during a commit | the two copies are written one after the other, each by one LEB change that the design assumes atomic; that has not been measured on the real NAND with power cuts (section 5.5), and a torn copy fails its CRC and is ignored | X if neither copy changed, Y if at least one whole new copy is readable (the newest valid copy wins). No repair is installed, so the copies can stay unequal |
| Power loss while Linux writes slot Y | Y not `BOOTABLE` (W1), provided at least one valid record remains readable | X. Vol+ and a request for Y skip Y before loading its FIT |
| The fallback slot Y fails to load or verify (FALLBACK or BOTH_FAILING chose it) | E9 loads X in the same boot, state `X2`, reason `fallback-load-failed` | X boots if it loads; a crash of X still counts. STOP only when both FITs fail to load or verify in the same boot |
| One record copy corrupt | the other copy is used; Design A has Linux repair the stale one, but no repair is installed (section 5.5, "Repair") | a commit interrupted between copies can leave only the previous record readable |
| Both copies corrupt or missing | only A is eligible, even if B was committed and A was being updated. An incomplete A may stop in U-Boot or repeatedly fail in stage 1 | No automatic return to B. Recreating the record requires a healthy A with reason `no-record`, proof of health and confirmation, and two readable but invalid copies. A persistent read error prevents recreation |
| Committed slot crashes repeatedly (`max_fail` = 3) | fc 1, 2 → X; fc 3 → Y if `FALLBACK_ALLOWED` and Y `BOOTABLE` (`Y4`, reason `fallback`) | degraded, reported to Home Assistant; section 5.5 says what Linux does next |
| The fallback slot crashes too | `Y4` counts like `X2`: fc 4, 5 → Y again; fc 6 = 2 · `max_fail` → `both-failing` | see the next row |
| Both slots keep crashing (fc ≥ 2 · `max_fail`) | development builds wait 30 s at the prompt (boot-only fastboot when built in). Then, and at once in production, U-Boot alternates one slot per reset: the slot the previous boot did not run, X ↔ Y. fc saturates at 15 and never wraps | bounded alternation, never a loop on one slot while the other is bootable. With Y not `BOOTABLE` or `FALLBACK_ALLOWED` clear there is nothing else to boot, and X is retried on every reset; getting out needs a healthy boot, UART or USB. There is no demonstrated remote recovery on the disconnected bench. |
| Isolated crashes weeks apart | each locally healthy run clears `FAIL_COUNT` | every crash counts from 1; no spurious fallback |
| `reboot <arg>` with an unlisted argument | `syscon-reboot-mode` writes nothing; `OD_STATE` keeps its boot value | counted as abnormal. Avoided: the agent only uses listed commands |
| U-Boot hangs reading NAND | the 15 s watchdog fires; `OD_STATE` is already `X2`, so fc goes up | fallback after `max_fail` |
| Vol+ stuck or misread | Vol+ held continuously for 5 s selects MANUAL (M1). A press read as short boots Y as a key trial, which can never be committed; without `R` before 300 s the board resets, and a short press at that reset picks Y again, so a repeated short press can override `trial-failed` every time. X boots (`trial-failed`) only after a reset with no press and `FAIL_COUNT` below `max_fail`; a bad FIT falls back | the key never changes the record |
| BL2 or BL31 rewrites the scratch bits | caught by the Phase 1 survey; if it happens, the state reads as clean | only trial and fail-count information is lost |
| `uboot_*` itself broken | outside Design A; depends on BL2's own slot fallback (Q5) | **needs USB**. The former bench no longer meets this condition |

## 6. Factory calibration (`idme_nand`)

| Criterion | U-Boot puts the values into the DT | Linux userspace reads `idme_nand` |
|---|---|---|
| U-Boot size and risk | an IDME parser and node creation; the Wi-Fi chip is an SDIO child of `mmc1` with no DT node today | none |
| Kernel support | `local-mac-address` needs an injected child node; there is no binding for the TSL2540 lux calibration | MAC set with `ip link` before link-up; Bluetooth address through mgmt `public-addr`; the agent scales lux |
| Privacy | world-readable under `/proc/device-tree`, so it ends up in pasted DT dumps | a root-only file, never logged |
| Failure isolation | a parser bug can stop the boot in every slot | a parser bug degrades one feature in one slot |

**Decision: userspace only.** It keeps U-Boot small, and keeps MAC addresses and serials out of the DT. It also confines a parser bug to one slot.
- An early init script (`S05idme`) opens `/dev/ubi0_<idme_nand>` read-only (never `ubiupdatevol`) and writes `/run/opendot/idme.json` with mode 0600.
- The script applies the Wi-Fi and Bluetooth addresses. The agent uses the lux calibration and the board ID.
- `persist` is not mounted. If it ever is, it is mounted read-only.
- The agent's UBI guard rejects any write outside this allowlist: inactive `boot_*` and `system_*`, `cache` LEB 0 and 1, and `userdata`.

## 7. Governance and bring-up

### 7.1 Risk classes under `CLAUDE.md`

| Step | Class | Needs |
|---|---|---|
| Phase 0 build, tests, documentation | none | CI |
| Any step on the USB test unit (Phases 1–6) | — | Jakub's approval in the executing thread, because it is one of the other two units (`CLAUDE.md`), on top of whichever row below applies |
| Booting U-Boot from RAM (Phases 1–3) | risky | `reviewer`, Echo lock, a written way back |
| The `cache` claim and record writes (Phase 3 on) | very risky (boot metadata) | `risk-reviewer` |
| Writing the inactive `boot_Y`/`system_Y` with an image that has not passed its boot and health trial (Phase 3 and 5 trials) | very risky (`CLAUDE.md` exempts only images that have passed their trial) | `risk-reviewer` |
| A second-stage U-Boot written into `boot_a` (Phase 4a harness) | very risky | `risk-reviewer`; USB test unit only |
| Writing `uboot_*`, flipping BL2's slot choice | very risky | `risk-reviewer` and Jakub; USB test unit only |
| Any change to `anti-rollback-version` | one-way | Jakub's explicit approval. The plan is to never do it |

**No unit has USB now**, so none receives `uboot_*`, a `cache` record or a BL2 slot change unless Jakub writes in the thread that the unit may be lost.

**The USB test unit** is now the bench unit and the development Echo. It is not touched without Jakub's approval in your own thread, so each phase on it (1–6) starts only after Jakub approves it in the thread that runs it. The recovery plan cannot depend on UART access (section 3.7). Before any NAND write on it:
1. a full raw NAND dump including OOB, kept off-repo;
2. a currently available and retested USB RAM recovery path (echo64 BL2 RAM boot, then rewriting stock `uboot_*` from RAM Linux);
3. a written way back;
4. the Echo lock;
5. `Start`/`Done` comments on #1.

**Rules that hold throughout:**
- All NAND writes are made by Linux. OpenDot U-Boot's fastboot offers `boot` only.
- No vendor image, dump or backup is ever committed. Only header formats are documented.

### 7.2 Phase gates

| Phase | Scope | Pass criteria |
|---|---|---|
| **0: offline** | container build, CI, never flashed | every gate in section 3.4 |
| **1: RAM bring-up** (USB test unit, `snand` disabled) | `u-boot.bin` as the kernel of echo64's RAM FIT (`ramboot`), through its Image header | All of these are recorded:<br>• UART banner, `CurrentEL`, `CNTFRQ` = 13 MHz, 512 MiB of DRAM; `bdinfo` window at or above `0x5C000000`<br>• Vol+ readable over I2C4; the watchdog resets the board<br>• **scratch survey:** a per-bit survival table for `0x20`/`0x24` across U-Boot `reset`, watchdog timeout, Linux `reboot`, panic, PSCI `SYSTEM_RESET` and power-on reset<br>• `mboot-params` dumped<br>• the SiP matrix (section 4.3)<br>• the RAM FIT boots Linux with `nproc` = 4 at EL2<br>• pstore survives a warm reset<br>• the time from `bootm` to the watchdog probe |
| **2: read-only UBI** (RAM U-Boot) | `snand` enabled, `mtk-snand` read path | • `ubi part ubi0 2048` attaches in `ro_mode`, and volumes and LEB counts match section 1.1<br>• SHA-256 of `uboot_a/b`, `tee1`, `boot_a/b`, `idme_nand`, `misc` and `cache` equals what read-only Linux reports<br>• 0 uncorrectable reads; erased-sector fixup exercised<br>• **raw NAND dump byte-identical before and after 50 attach cycles**<br>• attach takes ≤ 1.5 s |
| **3: end to end from RAM** | RAM U-Boot boots `boot_X` from NAND; Design A live. Prerequisites: the health-gated watchdog, the stage-1 reset and `opendot-bootstate` (section 5.5), Q3 answered. Linux writes the `cache` record (claim, then both copies per update) and, for the trial, the inactive `boot_Y` and `system_Y`; `risk-reviewer` covers both kinds of write | • one normal boot, one trial, one commit and one rollback<br>• `/chosen` correct<br>• `FAIL_COUNT` cleared after a healthy run<br>• raw NAND dump before and after, compared per PEB through its VID header: changes only in PEBs of `boot_Y`, `system_Y`, `cache` LEB 0/1 and `userdata`, and in erase-counter headers of PEBs UBI erased for them. Two UBI metadata changes are also allowed: the PEBs of the UBI layout volume (`vol_id` `0x7FFFEFFF`, LEB 0 and 1), which `ubi_change_vtbl_record()` rewrites when `ubiupdatevol` sets or clears an update marker (also for the claim's `ubiupdatevol -t`); and `cache` LEB 2 and up, which `ubiupdatevol -t` unmaps, so their PEBs become erased or free with a new erase-counter header. None in `uboot_*`, `boot_X`, `system_X`, `idme_nand`, `persist`, `misc`, `tee*`, `scp`, `mcupm`, BL2 or the bad-block table |
| **4: first NAND U-Boot** (USB test unit) | **4a:** U-Boot as a second stage in `boot_a`, the stock `uboot_*` unchanged. **A bring-up and verification harness, not Design A** (section 5.1): the A/B decision is off, and U-Boot only proves that it starts from NAND under the vendor `uboot_a`, attaches UBI read-only with the checksums of Phase 2, and boots a Linux FIT supplied over USB (boot-only fastboot) or from RAM. **4b:** U-Boot in the BL2-inactive `uboot_*`, packed by `pack-uboot-fit.sh` with `anti-rollback-version = 2`, then BL2's slot choice flipped (`risk-reviewer` and Jakub). `boot_a` holds a kernel FIT again, and Design A over `boot_a`/`boot_b` starts here | • 20 consecutive cold boots<br>• switching back restores stock<br>• the USB recovery path re-tested after flashing |
| **5: fault injection** | every row of section 5.7, plus a sysrq crash in a trial, an early-hang kernel, the agent stopped, a wrong Wi-Fi key, an empty `system_Y`, a one-byte FIT corruption, an interrupted `ubiupdatevol`, garbage in one and in both LEBs, Vol+ short and long, `reboot bootloader` (`0xC1`, M1) and a plain `reboot` with BL2's 3 left in [3:0] (`0xC0`, N1), 3× and 6× committed panics, a crashing fallback slot, the `both-failing` alternation, a stage-1 failure in a committed boot, the agent killed, a crash after a healthy run, random `OD_STATE`, and power cuts at 5 boot points | • every case ≥ 3 runs with the expected slot and reason<br>• **≥ 200 power cuts during commit, zero unbootable outcomes**<br>• raw NAND diff limited to Linux-owned regions |
| **6: dual-slot OpenDot** | both slots OpenDot; both `uboot_*` identical OpenDot builds; `tee`, `scp` and `mcupm` stock; FIT signature with `required = "conf"` (private key off-repo); optional U-Boot SiP instead of patch 0006 | • 50 alternating updates, all committed or rolled back correctly<br>• rollback triggered from Home Assistant<br>• weekly read-disturb scrub running |

**Phase 1 status after Run 2 (section 3.7) and Phase 3 Run 1 (section 3.9).** The USB test unit has no UART, so fastboot `getvar` stands in for the banner and `bdinfo`.
- **Done [P]:**
  - U-Boot runs from RAM through BL2's USB download path, after a cold power-on and after a warm reset (`fastboot reboot`);
  - boot-only fastboot at High Speed;
  - `CurrentEL` 3 on this path (Q8); `CNTFRQ` 13 MHz, written by U-Boot itself at EL3;
  - 512 MiB of DRAM; `relocaddr` `0x5ff98000`, at or above `0x5C000000` (`malloc` and `sp` not read);
  - the telemetry record survives U-Boot's reset, a watchdog timeout and Linux `reboot -f`, `sysrq b` and a panic;
  - the scratch survey (Q7): `fastboot reboot`, a watchdog timeout and a power cut in Phase 2 Run 1 (section 3.8), Linux `reboot -f`, `sysrq b` and a panic in Phase 3 Run 1 (section 3.9);
  - a RAM Linux 6.12 boot over `fastboot boot` at EL2, single CPU (`nproc` 1, section 4.3), in Phase 3 Run 1. `nproc` = 4 at EL2 needs BL31, so not on this path;
  - pstore across a warm reset: `console-ramoops-0` and `pmsg-ramoops-0` read back in the next Linux after `reboot -f` and `sysrq b`, and the console zone's header read by U-Boot after all three Linux resets;
  - the time from `bootm` to the watchdog probe: `mtk_wdt` probes at 0.6187 s of kernel time, about 2 s after `fastboot boot`, inside U-Boot's 15 s timeout.
- **Open:**
  - the scratch survey for a PSCI `SYSTEM_RESET`, with Q9 in Phase 4b: the USB path has no BL31;
  - Vol+ over I2C4 (Q10): Phase 2 Run 2 proved the I2C4 clock, and its follow-up read the CPLD register with both buttons released (`reg=0x1e`); only the reading with Vol+ and Vol− held is open (section 3.8);
  - the `mboot-params` dump and the SiP matrix.

**Phase 2 status after Run 2 (section 3.8) and Phase 3 Run 1 (section 3.9).** The read-only UBI path passed on hardware.
- **Done [P]:**
  - `mtk-snand` probes `MT29F4G01ABBFD` with MT7986's `latch_lat` and `sample_delay`, and every MTD device is read-only;
  - `ubi0` attaches in `ro_mode` in 0.93 s, within the 1.5 s limit, with 2027 good PEBs, none bad or corrupted, and 17 user volumes whose LEB counts match section 1.1;
  - twelve whole-volume reads with no ECC error, with Continuous Read on: `uboot_a/b`, `tee1/2`, `boot_a/b`, `scp_a/b`, `mcupm_a/b`, `misc` and `cache`, every A/B pair byte-identical;
  - FIT metadata and SHA-256 of the stock volumes, with `anti-rollback-version` 2 on `uboot_*` and `tee*`;
  - `univpll` 2496 MHz, so `i2c_pwr_sel` gives I2C4 124.8 MHz;
  - Q10, released state: `opendot-volplus` read CPLD `0x08` register `0xF0` twice as `reg=0x1e volup=0 voldown=0`, so `mtk_i2c` with AP_DMA works on MT8519 for non-zero-length messages;
  - **passed:** the SHA-256 cross-check with read-only Linux 6.12 (Phase 3 Run 1, T2): Linux attaches `ubi0` read-only (`ro_mode` 1, 0 bad and 0 corrupted PEBs), and the SHA-256 of all ten stock firmware volumes (`uboot_a/b`, `tee1/2`, `boot_a/b`, `scp_a/b`, `mcupm_a/b`) equals U-Boot's byte for byte;
  - **passed:** whole-volume reads in Linux of `idme_nand`, which Run 2 did not read, `misc`, `cache`, `system_a` and `system_b`, each to its end with rc 0 and no UBI or ECC error. Their digests are per-unit data and were not computed;
  - **passed:** with patch `0011`, `opendot-i2c4-scan` answers `none` in 0.001 s without a reset (Phase 3 PR C Bench Run 1, section 3.10).
- **Open:**
  - Q10: `opendot-volplus` with Vol+ and Vol− held, to confirm the active-low polarity on a press;
  - the raw NAND dump before and after 50 attach cycles, and an exercised erased-sector fixup;
  - the volatility of the `0xB0` Continuous Read bit, against the datasheet or on hardware, if a warm reset after `nand-probe` is ever needed; until then a power cut ends every such boot.

**Phase 3 status (sections 3.9 and 3.10).** Phase 3 PR A adds the RAM-only `phase3-ram-linux` build, `opendot-pstore` and `tools/make-ram-linux-fit.sh`; PR B (#14) adds `opendot-bootstate` and `reboot-mode-opendot` to Linux; PR C readies the main build for Design A and adds the `ab-dryrun` and `ab-chosen` hooks. None of them writes NAND. Every RAM-only Phase 3 gate has passed on the USB test unit.
- **Done [P], PR A, Bench Run 1 (section 3.9):**
  - T1: Linux 6.12.120 from `fastboot boot` at EL2 behind U-Boot's EL3 vectors, one CPU, no PSCI or OP-TEE probe, `mtk_wdt` probed at 0.6187 s and fed for 141 s, every MTD partition without `MTD_WRITEABLE`, a root shell over USB gadget serial;
  - T2: read-only UBI attach in Linux and the SHA-256 of gate 2, 10 of 10 stock firmware volumes equal to Phase 2 U-Boot's, plus clean whole-volume reads of `idme_nand`, `misc`, `cache` and `system_a/b`;
  - T3: Q7's scratch survival and pstore across Linux `reboot -f`, `sysrq b` and a panic, with `WDT_STA` 0 after each.
- **Done [P], PR B and PR C, Bench Run 1 (section 3.10):**
  - PR B: `opendot-bootstate` binds without `bind` or `unbind`, and `clear_fail_count` rejects `0` and `foo` and clears [19:16] on `1`, keeping [31:20]; `reboot-mode-opendot` writes `0xC0` into [15:8] on `reboot -f` and keeps [31:16]; an abnormal end (`sysrq b`) writes nothing to [15:8];
  - PR C: `fdt_status_okay()` sets both watchdog children to `okay`, and `/chosen/opendot,slot` and `opendot,fail-count` reach Linux; patch `0011` makes `opendot-i2c4-scan` answer `none` without a reset; `ab-dryrun`, with the guarded `od_read_key()` and E9's FIT check, gives the stock verdict `slot=a act=BOOT rec=none fc=0 fit=ok` on `0x00000003` and on `0xab5dc003` (`OD_STATE` `0xC0`, [3:0] = 3, fail count 13 → 0), never `MANUAL`, and writes nothing.
- **Open on hardware:** Vol+ held (Q10); the one hang in three warm catches (section 3.10). `reboot bootloader` (`0xC1`, M1), which BusyBox `reboot` cannot send, passed [P] in Phase 5a T8 (section 3.13) through a `reboot(2)` helper.
- **Next:** the end-to-end criteria of the Phase 3 row above, which need Design A live and Linux writes to `cache`, `boot_Y` and `system_Y`, in a later PR, each behind `risk-reviewer` and Jakub's approval.

**Phase 4b status after the first NAND boot (section 3.12).** On the USB test unit only. The OpenDot FIT went into `uboot_a`, the copy BL2 already boots, with no BL2 slot flip; `boot_a` holds PR #14's Linux 6.12 RO FIT.
- **Done [P]:**
  - Drill B: a gated Linux `ubiupdatevol` of `boot_a` and the full restore of the stock `boot_a`, each read back byte for byte in Linux and, after a cold power cut, in U-Boot's `mtk-snand`, with 0 bad and 0 corrupted PEBs;
  - `boot_a` and then `uboot_a` written and read back the same way, `uboot_a` as a 4-LEB FIT with `anti-rollback-version = 2`;
  - one autonomous cold NAND boot without a USB loader: BL2 runs OpenDot U-Boot from `uboot_a`, Design A picks slot A (`no-record`), and Linux 6.12 comes up at EL2 with four CPUs, `mtk-wdt` and `opendot-bootstate` bound (Q8);
  - the main build's telemetry trail `ilkKpPxXnNuUdrRb` and `OD_STATE` `0xA2` read back after a warm reset.
- **Open:** 20 consecutive cold boots (5 done in Phase 5a T9, section 3.13); switching back to stock; the USB recovery path re-tested after flashing beyond the one warm catch; Q9 (PSCI `SYSTEM_RESET`); Q5 (BL2's choice between `uboot_a` and `uboot_b`).
- **Next:** Phase 5, `system_a/b` and the rollback matrix; the unit is powered off with OpenDot `boot_a` and `uboot_a` in place.

**Phase 5a status (section 3.13).** On the USB test unit only; `boot_b` and `cache` written by the gated RAM flasher (14 of 14 writes passed), then restored to the unit's own backups.
- **Done [P]:**
  - a trial of B (`0xB3`), its commit (seq 2) and a return to A;
  - rollback of a crashed trial (`trial-failed`) and of a trial whose FIT fails its hash (`trial-load-failed`), and `fallback` from a committed slot whose FIT fails;
  - record selection with either copy bad, both bad (`no-record`) and the newest valid seq;
  - 3 committed crashes to `fallback` (`fail-count` 3), 6 and 7 to the `both-failing` alternation with its 30 s delay, and `clear_fail_count` restarting the count;
  - `reboot bootloader` (`0xC1`) to `manual` (M1), with `0xC1` kept across U-Boot's `fastboot reboot`;
  - 5 genuine cold power cycles, each `a normal`;
  - `boot_b` and `cache` restored and checked in Linux and in U-Boot's `mtk-snand`;
  - bit 13 of `NONRST_REG2` after a NAND `reboot -f` (`0xE0`), with no effect on Design A.
- **Open:** Q9 (no kprobes in the kernel); Vol+ held (Q10) and the `key` paths; both FITs corrupt; ≥ 200 power cuts during commit; ≥ 3 runs of each case, the raw NAND diff and the other rows of the Phase 5 gate.
- **Next:** Phase 5b, `system_a/b` with the SquashFS rootfs and a full OpenDot OS boot.

**Phase 5b status (Option A, section 3.14).** On the USB test unit only; `system_a/b`, `boot_a/b` and `cache` written by the gated RAM flasher.
- **Done [P]:**
  - PR #14's unmodified SquashFS in `system_a` and `system_b`, and the Phase 5b FIT (`mt8519-amazon-cannoli-ro.dtb`, no ramdisk overlay) in `boot_a` and `boot_b`, both FITs read back in U-Boot's `mtk-snand` after a cold power cut;
  - an autonomous cold NAND boot of each slot: `stage1/init`, read-only UBI attach, `ubiblock` and the SquashFS root on `system_a` (`cache` `a`, seq 1) and on `system_b` (`b`, seq 2), each reaching `userdata` and copying the stock Wi-Fi configuration;
  - the full userspace boot, with an SSH `authorized_keys` on `userdata`: `switch_root`, the `opendot login:` prompt on `ttyGS0`, `opendot-watchdogd` running and `dropbear` listening on port 22.
- **Open:** Wi-Fi, SSH over the LAN and `clear_fail_count` by a healthy system, which wait for a real `/techo5-linux/wpa_supplicant.conf` on `userdata`; the stock one has no `network` block.

**Phase 6 status (section 3.15).** On the USB test unit only; `uboot_b` written by the gated RAM flasher.
- **Done [P]:**
  - both bootloader slots hold the same OpenDot U-Boot `v2026.10`, `uboot_a` = `uboot_b` (`0386851f…5cd9`), read back in Linux and, after a cold power cut, in U-Boot's `mtk-snand`;
  - an autonomous cold NAND boot to the OpenDot login afterwards.
- **Open:** FIT signing with `required = "conf"` on hardware (built and tested offline, [fit-signatures.md](fit-signatures.md)); 50 alternating updates; rollback triggered from Home Assistant; the weekly read-disturb scrub; Q5, BL2 booting `uboot_b` directly.

### 7.3 Implementation PRs

There is one PR per phase, each with `Refs #6`. The first PR adds `bootloader/`, `tools/build-bootloader.sh`, the CI job and the Phase 0 gates. In the same PR, `docs/upstream.md` gets rows for:
- U-Boot `v2026.10` (GPL-2.0+);
- `mtk-snand` (GPL-2.0 OR BSD-3-Clause, `99042fe2`);
- the echo64 DTS reuse;
- every patch.

## 8. Open questions

Resolved on 2026-12-18:
- **Q1** (who loads SCP and MCUPM): BL2 [S]. U-Boot loads neither.
- **Q2** (BL2's container for `uboot_*`): a FIT with `anti-rollback-version = <2>` [S], section 3.5.
- **Q4** (where stage 1 reads the slot suffix): from `/chosen/bootargs` in the FDT [S], section 5.6.
- **Q6** (the SPI-NAND part, `latch_lat` and `sample_delay`) [P], Phase 2 Runs 1 and 2 (section 3.8): Micron `MT29F4G01ABBFD` (`2c 35`), probed by `mtk-snand` with patch `0009` as `SPI-NAND: MT29F4G01ABBFD (512MB)`, `sz=0x20000000 eb=0x40000 pg=0x1000 oob=256`. MT7986's `latch_lat` 0 and `sample_delay` 40 read it, and reads decode with Continuous Read on: the read-only attach and twelve whole-volume reads gave no ECC, VID header or EC header error. Whether the `0xB0` bit is volatile is tracked in section 2.2, not here.
- **Q7** (which bits of `0x10007020`/`0x10007024` survive which reset types, and whether BL2 writes them) [P], Phase 1 Run 2 (section 3.7), Phase 2 Run 1 (section 3.8) and Phase 3 Run 1 (section 3.9), for all six reset paths measured: all 32 bits of `NONRST_REG` and bits [31:16] of `NONRST_REG2`, `FAIL_COUNT` [19:16] included, survive U-Boot's `fastboot reboot`, a genuine TOPRGU watchdog timeout (`oem board:wdt-timeout`), Linux `reboot -f`, Linux `sysrq b` and a Linux kernel panic, and a 10 s power cut clears them to `0` and `0x00000003`. BL2 writes `NONRST_REG2` [1:0] = 3 on every boot through its USB download path. `WDT_STA` read 0 after every one of these resets, so it cannot tell a watchdog reset from any other on this path, and Design A relies on `NONRST_REG2` alone, never on `WDT_STA`. Not covered by this answer: a PSCI `SYSTEM_RESET`, paired with Q9 in Phase 4b because the USB path has no BL31; `OD_STATE` [15:8], which `nonrst-set` does not write; and the full survey after a NAND boot. One NAND-boot point is measured (Phase 4b, section 3.12): after `sysrq b` from a NAND-booted Linux, `NONRST_REG2` read `0x0000a203`, the main U-Boot's `OD_STATE` `0xA2` kept and BL2's 3 in [3:0]. Phase 5a (section 3.13) adds three more: after `reboot -f` from NAND Linux it read `0x0000e003`, with bit 13 set on top of `0xC0` (likely BL2's warm-reset path when [3:0] is 0, not proven; Design A treats `0xE0` as `0xC0`, so nothing may assert `== 0xC0`); after `reboot bootloader` `0x0000c103`; and after `reboot -f` from the USB-booted RAM flasher `0x0000c003`. `OD_STATE` `0xC1` also survived the RAM U-Boot's `fastboot reboot` (T8), and `FAIL_COUNT` climbed from 0 to 7 across seven NAND-boot `sysrq b` resets (T7).
- **Q8** (entry EL and `CNTFRQ` at U-Boot entry) [P]. **USB RAM path**, Phase 1 Run 2 (section 3.7): `CurrentEL` 3, because BL2's USB download path skips BL31; `CNTFRQ_EL0` reads 13 MHz, but U-Boot writes that value itself at EL3. **NAND boot**, Phase 4b (section 3.12): the main `u-boot.bin` in `uboot_a` runs at EL2 behind BL31 (`/chosen/opendot,el` `00 00 00 02`), BL31 leaves `CNTFRQ_EL0` at 13,000,000 Hz (`opendot,cntfrq` `00 c6 5d 40`), and Linux logs `CPU: All CPU(s) started at EL2` with four CPUs online through `PSCIv1.1`. The vendor-U-Boot second stage of Phase 4a was not measured.
- **Q13** (`SPDX-License-Identifier` headers): approved by Jakub (2026-12-18) as the sole allowed header line in new source, DTS and script files alongside `CLAUDE.md`'s no-comments rule.
- **Q14** (`opendot-bootstate` kernel helper): approved by Jakub (2026-12-18) as the Phase 3 interface for clearing `FAIL_COUNT` at run time (instead of `/dev/mem`).

Still open:

| # | Question | Needed before |
|---|---|---|
| Q2b | Does BL2 on an unlocked `cannoli` accept a FIT with a non-Amazon payload, and with which seal or signature? **RAM path [P], Run 2:** BL2's USB download mode runs the non-Amazon `u-boot-phase1-usb.bin` from RAM, after a cold power-on and after a warm reset. **NAND path [P], Phase 4b (section 3.12):** BL2 loaded and ran the `pack-uboot-fit.sh` FIT with OpenDot's `u-boot.bin` from `uboot_a` on a cold power-on. Which seal or signature BL2 checks is still not known | Phase 4b |
| Q3 | Do TECHO5, Fire OS or their recovery modes mount or format `cache`? | Phase 3 |
| Q5 | How does BL2 choose between `uboot_a` and `uboot_b` (the slot priority in `misc`, the LEB-3 switch), and does it fall back to the other copy when one fails to load? **From the static analysis of the known BL2 build:** by priority, tries and a *successful* mark in `misc`. Only if its first slot is not marked successful does a record in `reserve_*` replace it. A successful slot has no fallback ([what BL2 does](uboot-wifi-ota.md#what-bl2-does)). Not yet shown on hardware | Phase 4b |
| Q9 | Does BL31 v1.6's PSCI `SYSTEM_RESET` work, or must reset always go through the watchdog? Not testable on the USB RAM path, which has no BL31 (Q8); Run 2's `fastboot reboot` used U-Boot's own reset. Q7's scratch survival across a PSCI `SYSTEM_RESET` is measured with it, in Phase 4b. **Still open after the first NAND boot** (section 3.12): BL31 is now present (`psci: PSCIv1.1 detected in firmware`) and `mtk-wdt` probes, but no PSCI `SYSTEM_RESET` was sent, so which handler carries out a reset is not known | Phase 1 |
| Q10 | Are I2C4's clocks and pinmux left on by BL2, so Vol+ works before the Phase 2 drivers exist? **Clocks [P], Phase 2 Runs 1 and 2:** topckgen `0x0D0` 3, infracfg_ao `0x0AC` 0 and `0x094` 0, `0x11009E00` 0: every I2C4 gate is on and `i2c_pwr_sel` is on parent 3, `univpll3_d4`; Run 2 read `univpll` `CON1` `0x00180000`, so `univpll` is 2496 MHz and `univpll3_d4` 124.8 MHz, the rate of the DT stand-in, and the guard passed. **Run 2:** `opendot-i2c4-scan` reset the SoC after 0.113 s, and the power cut that brought the unit back erased the record. Cause [S] (section 3.8): `dm_i2c_probe()` sends a zero-length message with no buffer, `mtk_i2c` calls `flush_cache(0, 0)`, its `dc civac` at address 0 faults because `mt8519_mem_map` does not map it, and U-Boot panics and resets. **CPLD read [P], Run 2 follow-up:** `opendot-volplus` read CPLD `0x08` register `0xF0` twice as `reg=0x1e volup=0 voldown=0` with both buttons released, with no reset: `mtk_i2c` with AP_DMA works on MT8519 for non-zero-length messages, BL2 leaves the I2C4 pinmux usable, and the scan reset is confined to the zero-length probe, which Design A never sends. Still open: the reading with Vol+ and Vol− held, to confirm the active-low polarity on a press; the zero-length fix is patch `0011` (section 3.10), and the main build reads Vol+ without a zero-length probe | Phase 2 |
| Q11 | The vendor U-Boot's read limit for `boot_a` (12,697,600 B by disassembly [S]) bounds the Phase 4a harness FIT, which holds U-Boot alone and no Linux kernel (section 5.1: Phase 4a is not Design A). Does the vendor U-Boot accept such a FIT, and does it check anything else in it? | Phase 4a |
| Q12 | What should a long Vol+ press do in a production build: a prompt, the other slot, or nothing? | Phase 5 |
