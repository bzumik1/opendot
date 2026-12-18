# Mainline U-Boot for cannoli (MT8519)

Status 2026-12-18: analysis and design. Nothing here has been built or run on hardware. `echo1` has no USB and is excluded from every step until the full chain has been validated on a development unit with USB.

Tracking issue: #6.

Labels:
- **[P]** read on an Echo.
- **[S]** stated by source code or disassembly, by firebreak's notes, or by inspection of a local backup image.
- **[A]** an assumption or a design choice. Check it on hardware, or against the pinned upstream commit, before relying on it.

Read with: [boot chain](boot-chain.md) (decision of 2026-12-18: the vendor U-Boot stays on `echo1`, and OpenDot U-Boot runs there as a second stage), [Buildroot](buildroot.md) and [upstream](upstream.md). Those three links resolve once PRs #4 and #5 merge. The repository rules are in `CLAUDE.md`, from PR #2.

## Summary

- **Goal.** A clean, source-built mainline U-Boot `v2026.10` for `cannoli`, with no vendor blobs in the repository. The layout follows WallView: `bootloader/u-boot/`, `tools/build-bootloader.sh`, reproducible output and `SHA256SUMS`.
- **Two entry paths, one binary.**
  - **Second stage.** OpenDot U-Boot is built with an arm64 `Image` header, so a vendor U-Boot or echo64's RAM boot can start it like a Linux kernel. This matches the [boot chain](boot-chain.md#4-opendot-own-u-boot-as-a-second-stage) decision and needs no write to `uboot_a`/`uboot_b`.
  - **First stage after BL2.** The same `u-boot.bin` goes into a BL2-compatible FIT in `uboot_*`. Only on a development unit with USB, Phase 4 or later.
- **NAND is read-only in U-Boot**, enforced in five independent layers (section 5.2).
  - Mainline has no driver that reads `cannoli`'s NAND as it is written: the controller's BCH ECC, 1024-byte sectors and an 8-byte FDM.
  - The read path therefore comes from MediaTek's standalone `mtk-snand` driver (`mtk-openwrt/u-boot`, commit `99042fe2`, GPL-2.0 OR BSD-3-Clause), with an MT8519 entry added.
- **A/B rollback (Design A).**
  - The slot record is stored twice, in `cache` LEB 0 and LEB 1. Only Linux writes it, with an atomic LEB change (`UBI_IOCEBCH`).
  - A one-shot trial state lives in a TOPRGU scratch register.
  - U-Boot hands its decision to Linux through `/chosen`.
  - U-Boot never writes NAND.
- **Bring-up** runs in Phases 0–6, each with hard pass/fail gates. Phase 0 is offline. Phases 1–3 boot U-Boot from RAM. The first NAND write of a U-Boot is Phase 4, on the USB unit.

## 1. Component ownership

`BootROM → BL2 → TF-A BL31 + OP-TEE → (SCP, MCUPM started by BL2) → U-Boot → Linux 6.12 → stage-1 initramfs → Buildroot + opendot-agent`

| # | Stage | Level | Stored in | Today | OpenDot |
|---|---|---|---|---|---|
| 0 | BootROM | on-die | mask ROM | MediaTek, closed | stays; cannot change |
| 1 | BL2 (preloader) | secure | raw MTD `brhgptlk_0..3`, four one-block copies at `0x0`, `0x100000`, `0x200000`, `0x300000` [S] | MediaTek/Amazon, closed | **stays stock, never written**; `read-only` in every DT |
| 2 | TF-A BL31 v1.6 | EL3 | `tee1`/`tee2`; `atf@43000000`, 192 KiB [S] | closed | stays stock. Its SiP call `MTK_SIP_KERNEL_BOOT` (`0x82000115`) and PSCI 1.x are part of the platform contract |
| 2b | OP-TEE | S-EL1 | `tee1`/`tee2`; `optee@43040000`, 3 MiB [S] | closed | stays stock; `/firmware/optee` stays in the DT |
| 3 | SCP (tinysys), MCUPM | own cores | `scp` FIT (`0x00280000` and `0x48000000`), `mcupm` FIT (`0x0c540000`) | closed; **loaded by BL2** before BL31 and U-Boot start [S] | stays stock. OpenDot U-Boot loads neither |
| 4 | **U-Boot** | NS-EL2 expected [A] | `uboot_a`/`uboot_b`, 4 LEBs each; or `boot_a` as a second stage | Amazon's U-Boot (rooted on `echo1`) | **mainline v2026.10, built from source** |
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
- **No `ubi part` options needed.** `ubi part ubi0 2048` gives VID offset 2048 and data offset 4096. Because the EC and VID headers then share one minimum I/O unit, U-Boot switches UBI to read-only by itself (`drivers/mtd/ubi/build.c:777` at `v2026.10`) [S]. This is a bonus lock, not one of the five layers.

| Volume | LEBs | U-Boot access | Linux access (OpenDot) |
|---|---|---|---|
| `uboot_a/b` | 4 | none (BL2 loads it) | write only from Phase 4, on the USB development unit |
| `tee1/2`, `scp`, `mcupm` | — | none | never |
| `idme_nand`, `persist` | 1, 20 | none | read-only |
| `misc` | 1 | none | none |
| `boot_a/b` | 53 | **read** the FIT of the chosen slot | `ubiupdatevol`, inactive slot only |
| `system_a/b` | 508 | none | `ubiupdatevol`, inactive slot only |
| `cache` | 20 | **read** LEB 0 and LEB 1 | atomic LEB change of LEB 0 or LEB 1 only |
| `userdata` | 791 | none | read-write |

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
| Clocks | Framework in `clk-mtk.c` (`CLK_GATE_SETCLR`, `NO_SETCLR`, `NO_SETCLR_INV`, parent flags); mt8188 and mt7986 are the models | Phase 1: none. Phase 2: a minimal `clk-mt8519.c` with the gates in section 2.3, reusing the IDs from `mt8519-clk.h` |
| Pinctrl | `pinctrl-mtk-common` V1: per-base field tables (`i_base`), the DT `pinmux` property, `bias_set_v1` | Phase 2: `pinctrl-mt8519.c` with 109 pins and 9 register bases named as in the DT `reg-names`. Mode register at `0x300 + (pin / 8) * 0x10`, 4 bits per pin; direction `0x000`, output `0x100`, input `0x200`. Pull and drive tables come from echo64's Linux driver; how Linux's `bias_set_combo` maps onto `bias_set_v1` is unverified [A] |
| USB fastboot (optional, development only) | `mtu3` matches `mediatek,mtu3` and already supports `mediatek,force-vbus` and forced device mode. `phy-mtk-tphy` matches `generic-tphy-v2`. The DM core powers a device's `power-domains` | Phase 3: a power-domain driver for `mediatek,mt8519-power-controller` with SSUSBX only, modelled on `mt8188-power-domain.c`, plus the three USB clocks. Whether `ssusb_set_force_mode()` matches the `OTG_SEL` clear in echo64 patch 0001 is unverified [A]. **Boot only, never `FASTBOOT_FLASH`** |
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
- **Unknown timing.** `latch_lat` and `sample_delay` are not known. Read back the values BL2 leaves in the registers, or start from MT7986's [A].
- **Flash chip.** The part must be in `mtk-snand-ids.c`. Which chip `cannoli` uses is not recorded yet [A]; read the ID in Phase 1.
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
| I2C4 main | bit 1 of the plain register at `0x11009e00` | `infra_ao_i2c_pwr_bclk` (bank 4 bit 5) ← `i2c_pwr_sel` (topckgen `0x0d0` [2:0]) |
| I2C DMA `0x18` | bank 3 bit 18 | — |
| USB `0x03` / `0x33` / `0x34` | bank 2 bit 8 / bank 6 bit 9 / bank 6 bit 11 | — |
| USB refs `0x6e` / `0x6f` / `0x7a` | topckgen `0x104` bits 22 and 23, and `0x360` bit 0; inverted (a set bit means on) | — |

Linux marks the I2C4 and I2C DMA gates critical. `i2c_pwr_sel` can choose 26 MHz, `sys_26m_d2`, `univpll3_d8/d4` or `syspll2_d8`, so the clock driver reads the mux instead of a fixed-clock stand-in guessing the rate.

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
# CONFIG_EFI_LOADER is not set
# CONFIG_BOOTSTD is not set
# CONFIG_TOOLS_MKEFICAPSULE is not set
```

- **`LINUX_KERNEL_IMAGE_HEADER`** is a hidden bool, so `TARGET_MT8519` selects it. The arm64 `Image` header begins with a branch to `_start`, so the same `u-boot.bin` also works when BL2 jumps straight to `0x44e00000` [A, checked in Phase 0 by disassembly].
- **Size budget:** at most 921,600 B (900 KiB). The stock 8349 payload is 988,520 B, inside a 991,232 B FIT, inside the 1,032,192 B volume [S]. Estimated sizes (not measured): 380–480 KiB in Phase 1, 450–560 KiB in Phase 2, 550–700 KiB in Phase 3.
- **Phase 2 adds:** `CLK`, `PINCTRL`, `PINCONF`, `PINCTRL_MT8519`, `DM_I2C`, `SYS_I2C_MTK`.
- **`fragments/dev.config`:** `CMD_UBI`, `CMD_PSTORE` and a UART prompt (`BOOTDELAY=2`). UBI stays read-only through all five layers.
- **`fragments/fastboot.config`** (Phase 3): `POWER_DOMAIN`, `PHY`, `PHY_MTK_TPHY`, `USB`, `DM_USB_GADGET`, `USB_MTU3`, `USB_GADGET`, `USB_FUNCTION_FASTBOOT`, `CMD_FASTBOOT`, `FASTBOOT_BUF_ADDR=0x48200000`. **Never** `FASTBOOT_FLASH`.
- **Never in any build:** `ENV_IS_IN_UBI`, `ENV_IS_IN_MTD`, `CMD_SAVEENV`, `BOOTCOUNT_ENV`, `CMD_NAND`, `CMD_MTD`, `MTD_UBI_FASTMAP`, `FASTBOOT_FLASH`, `MTK_SPI_NAND_WRITE`.
- **Boot environment:** `fdt_high=0xffffffffffffffff`, `initrd_high=0xffffffffffffffff`. The board code does the slot decision and the load (section 5.5). No `bootcmd` touches NAND beyond that read.

### 3.3 `tools/build-bootloader.sh`

The script follows WallView's `tools/build-bootloader.sh` and runs inside `bootloader/Containerfile`:
- the same pinned `ubuntu:24.04@sha256:b70dd3c4…` base as `buildroot/Containerfile`;
- packages: `bc bison flex build-essential gcc-aarch64-linux-gnu libssl-dev python3 git device-tree-compiler`;
- for byte-identical toolchains, pin a `snapshot.ubuntu.com` date or a checksummed cross toolchain.

Steps:

1. `UBOOT_TAG=v2026.10`. Clone with `--depth 1`, then check `rev-parse HEAD` against the pinned commit.
2. Copy `src/` and the echo64 DTS over the tree. Apply `patches/*.patch`, then `UBOOT_TRIAL_PATCH` files, with `git apply`.
3. `export TZ=UTC LC_ALL=C SOURCE_DATE_EPOCH=$(git log -1 --format=%ct)`, with fixed `KBUILD_BUILD_USER`/`KBUILD_BUILD_HOST` and an empty `.scmversion`.
4. `make opendot_cannoli_defconfig`. If `UBOOT_FRAGMENT` is set, append it, run `olddefconfig`, and fail when any fragment line is missing from `.config`.
5. `make CROSS_COMPILE=aarch64-linux-gnu-`. Copy `u-boot.bin`, `u-boot`, `u-boot.dtb` and `u-boot.config` to `OUT_DIR`, then write `SHA256SUMS`.

### 3.4 Offline gates (Phase 0, container only, never flashed)

1. **Entry:** `readelf -h u-boot` shows `0x44e00000`, `_start` is at `0x44e00000`, and the first word of `u-boot.bin` branches to it.
2. **Size:** `u-boot.bin` ≤ 921,600 B, enforced by `BOARD_SIZE_LIMIT`. `__bss_end` stays below `0x44F40000`.
3. **DTB:** the DTB appended to `u-boot.bin` equals `u-boot.dtb` (`cmp` at the size of `u-boot-nodtb.bin`). Then assert:
   - `snand` has `reg-names` `nfi` and `ecc`;
   - all 8 partitions exist, and each one, `ubi0` included, has `read-only`;
   - only `uart0`, `snand` and `i2c4` are enabled;
   - `uart0` and `clk26m` carry `bootph-all`;
   - `/reserved-memory` is complete (section 4.1).
4. **Read-only:** scan `.config` for the forbidden symbols, and `nm u-boot` shows no NAND program or erase symbols.
5. **Memory clearance:** a script parses the DTB and asserts that none of these windows intersects a `reserved-memory` range:
   - `[0x44e00000, __bss_end)`;
   - the relocation window;
   - `loadaddr` + `0x7C00000`;
   - the FIT load addresses `0x40200000`, `0x46000000` and `0x52000000`.
6. **Reproducibility:** two clean builds in fresh directories give the same `SHA256SUMS`.
7. **Decision logic:** host unit tests of `od_decide()` (section 5.5) cover every OD_STATE × fail count × key × record-validity combination. The record's golden vectors are shared with the Rust `bootctl` code.
8. **BL2 container:** `tools/pack-uboot-fit.sh` (section 3.5) produces a FIT whose structure matches the stock one property for property, except the payload and its hashes. `anti-rollback-version` must be exactly 2.

### 3.5 The BL2 FIT container

BL2 loads `uboot_*` as a FIT [S]:
- `/images/kernel-1`: `arch = "arm64"`, `compression = "none"`, `load = entry = <0x44e00000>`;
- `/configurations/conf-1`: `anti-rollback-version = <2>`.

**The eFuse rule.** Before it starts a TEE, U-Boot, SCP or MCUPM image, BL2 compares the FIT's `anti-rollback-version` with the eFuse. It refuses an image that declares less, and **burns the eFuse up to an image that declares more** ([S], firebreak changelog, read from the bootloader code on 2026-12-13). Every stock build declares U-Boot 2. Therefore:

- **`anti-rollback-version = <2>`, never higher.** A higher value is a one-way eFuse burn. A lower one is refused.
- `tools/pack-uboot-fit.sh` runs only on the Mac. It reads the stock `uboot_a` FIT from the user's own backup under `~/.local/share/firebreak-backups/`, only to copy its structure: node and property names, hash algorithms, any signature or seal node. It never copies the vendor payload. The output stays outside the repository.
- The repository holds only `its/opendot-uboot.its`, with no vendor data.
- Whether BL2 on an unlocked `cannoli` accepts a FIT whose payload is not Amazon's, and under which seal, is the Phase 4 gate (Q2b). firebreak's rooted `uboot_a` runs on unlocked units, which suggests it can. OpenDot has not reproduced that.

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
| Early stack, early malloc, global data | below `0x44e00000`, growing down | about 9 MiB of headroom down to `kedump`'s end at `0x44512000` |
| `fdt_addr_r` (`fdt-1` load) | `0x46000000` [S] | used in place, with `SYS_FDT_PAD = 0x3000` for the `/chosen` fixups |
| `scriptaddr` | `0x46800000` | 1 MiB |
| echo64 stock-U-Boot fastboot buffer | `0x47000000–0x48000000` [S] | not used by OpenDot U-Boot |
| `loadaddr` (FIT staging), `FASTBOOT_BUF_ADDR` | `0x48200000`, size `0x7C00000` | ends at `0x4FE00000`, below `adsp`. A `boot_*` FIT of at most `0xD0B000` ends by `0x48F0B000` |
| initramfs (`ramdisk-1` load) | `0x52000000` [S] | kept in place; limit `0x5C000000` |
| U-Boot after relocation | `0x5C000000–0x60000000` | `ram_top = 0x60000000`. From the top down: MMU tables, relocated U-Boot, a 32 MiB malloc area (attaching UBI's 2027 PEBs needs a few MiB), global data, the relocated DTB, then the stack. Gate: `bdinfo` shows `relocaddr`, `malloc` and `sp` at or above `0x5C000000`. If firmware is found using the top of DRAM, cap it with `board_get_usable_ram_top()` |

- **MMU map (`mem_map`).** DRAM is normal cacheable memory, but the secure carve-out `0x42fc0000–0x43340000` stays unmapped, so no speculative non-secure access can raise an SError. `0x48000000–0x48100000` and `0x50000000–0x50f00000` may also stay unmapped. Peripherals at `0x0c000000–0x12000000` are device memory.
- **LMB.** The control DTB carries the same `/reserved-memory` nodes, so `lmb` refuses loads into them (`boot/image-fdt.c:131` at `v2026.10`) [S].

### 4.3 Entry level and the kernel handoff

U-Boot reads `CurrentEL` in `board_init_f` and logs it.

| Entry level | When | U-Boot behaviour | Linux boot |
|---|---|---|---|
| **NS-EL2, AArch64** (expected [A]) | behind BL31, from NAND or as a second stage | no GIC secure init, no `CNTFRQ` write; the `psci` node and `enable-method = "psci"` are passed through unchanged | allowed |
| NS-EL1 [A] | if BL31 enters non-secure code at EL1 | as above; the `MTK_SIP_KERNEL_BOOT` call then raises the kernel to EL2 | allowed after the Phase 1 gate |
| EL3, no BL31 | direct RAM bring-up only | `gic_init_secure`, `CNTFRQ_EL0 = 13000000`; diagnostics only | **refused** by the board code |

**Kernel entry contract** (arm64 `booting.rst`):
- MMU and D-cache off, cleaned to the point of coherency.
- `x0` is the DTB address; `x1`–`x3` are 0.
- Only the primary CPU runs. BL31 starts the others through PSCI `CPU_ON`.
- `CNTFRQ_EL0` reads 13 MHz; BL31 has to have set it [A].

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
| NAND writes by U-Boot | **none**, five layers (section 5.2) | every boot, and every `saveenv` |
| NAND driver scope | read path only | also a bit-exact port of patch 0011's sub-page program path. A parity bug corrupts the UBI that TECHO5 and Fire OS share |
| UBI attach | `ro_mode`: no scrub, wear-levelling or erase | read-write; scrub and wear-levelling can run during attach |
| UBI layout change | none (reuses `cache`) | new `env` volumes with 0 free PEBs, so another volume must shrink |
| Power loss during a commit | atomic LEB change plus a second copy: the old record or the new, never neither | the redundant environment covers it; writes during attach are not covered |
| Power loss during a trial | power-on reset clears the scratch register, so the last committed slot boots | the count persists |
| Wear | 4 KiB per commit, from Linux only | a write on every boot |

**Decision: Design A.** If the Phase 1 survey shows `NONRST_REG` (`0x10007020`) is entirely unused, the fail counter can move to mainline `u-boot,bootcount-syscon` instead of custom bits.

**Scope.** Design A as written assumes both `boot_*`/`system_*` pairs belong to OpenDot. That is true on a development unit, and from Phase 6. On `echo1`, slot B is TECHO5 and stays the default ([boot chain](boot-chain.md#4-opendot-own-u-boot-as-a-second-stage)). A kernel A/B confined to slot A needs its own design and Jakub's approval; it is out of scope here.

### 5.2 NAND read-only in U-Boot: all five layers are required

1. **Kconfig:** none of the forbidden symbols in section 3.2. `CMD_UBI` only in `fragments/dev.config`; production reads through the C API from board code.
2. **Control DTB:** every `fixed-partitions` child is `read-only`, `ubi0` included. That clears `MTD_WRITEABLE`.
3. **Driver:** program and erase are compiled only with `CONFIG_MTK_SPI_NAND_WRITE`, which no configuration enables.
4. **UBI `ro_mode`:** follows from layer 2, and from the shared EC/VID I/O unit (section 1.1). Attach with an explicit VID offset of 2048.
5. **CI gate:** the forbidden-symbol scan of `.config`, `nm` showing no program or erase symbols, and `fdtget` showing `read-only` on every partition.

**Read disturb.** BL2 and U-Boot read the `uboot_*` and `boot_*` PEBs on every boot, and Linux never does, so their bit-flips are never scrubbed. Linux reads both `boot_*` volumes weekly (`cat /dev/ubi0_N >/dev/null`), which lets Linux's UBI scrub them. Scrubbing `uboot_*` remaps PEBs, so it goes to `risk-reviewer` before it is enabled.

### 5.3 The slot record in `cache`

- **Claim, once.** Precondition: neither TECHO5 nor Fire OS mounts `cache` (Q3). Then `ubiupdatevol -t` truncates the volume (the only use of `ubiupdatevol` on `cache`), and both copies are written.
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
 14   1  max_fail      abnormal ends before fallback (0 means 3)
 15   1  reserved0     0
 16   8  commit_time   UTC seconds, informational
 24   8  build_id_a    first 8 bytes of SHA-256 of the system_a SquashFS
 32   8  build_id_b    same for system_b
 40  20  reserved      0
 60   4  crc32         IEEE 802.3 (zlib) over bytes 0..59
```

- **Valid record:** magic, version, length and CRC all match; `active_slot` ≤ 1; the active slot's `BOOTABLE` bit is set.
- **U-Boot reads** both LEBs and uses the valid copy with the newest `seq`. If neither copy is valid, it boots slot A with reason `no-record`.
- **Linux writes** over the older or invalid copy, reads it back and compares.
- **Invariant W1.** Before Linux starts writing the inactive slot Y, both copies must say `active = X` with Y's `BOOTABLE` bit cleared. That means two record writes, seq n+1 and then n+2.

### 5.4 TOPRGU scratch (TOPRGU at `0x10007000`)

What is known:
- **BL2 logs** both `NONRST_REG` (`0x10007020`) and `NONRST_REG2` (`0x10007024`) at startup [S].
- **Reboot mode.** BL2 uses bits [3:0] of `NONRST_REG2`: charger 1, recovery 2, bootloader 3 [S].
- **Survival is unverified.** Whether each bit survives a warm reset, a watchdog reset, a PSCI reset and a power-on reset **must be measured in Phase 1** before Phase 3 relies on it [A].

Proposed `NONRST_REG2` layout [A]. Every write is a masked read-modify-write.

| Bits | Owner | Meaning |
|---|---|---|
| [3:0] | stock reboot mode | U-Boot reads it, acts on it and clears it |
| [7:4] | unknown | never touched |
| [15:8] | OpenDot `OD_STATE` | values below |
| [19:16] | OpenDot `FAIL_COUNT` | consecutive abnormal ends of committed boots; written by U-Boot only |
| [31:20] | unknown | never touched |

| `OD_STATE` | Written by | Meaning |
|---|---|---|
| `0x00` | power-on reset | clean |
| `0xC0` | Linux, orderly reboot | clean |
| `0xA1` / `0xB1` | Linux, `reboot try-a` / `try-b` | trial requested |
| `0xA2` / `0xB2` | U-Boot | booting the committed slot |
| `0xA3` / `0xB3` | U-Boot | trial in progress |
| `0xA4` / `0xB4` | U-Boot | fallback boot |
| anything else | — | invalid; treated as `0x00` and logged |

**Linux writes it through the DT, with no `/dev/mem` and no kernel code.** A second `syscon-reboot-mode` node under the watchdog does it. That node is a DT change, so it gets a `reviewer`:

```dts
reboot-mode-opendot {
    compatible = "syscon-reboot-mode";
    offset = <0x24>;
    mask = <0xff00>;
    mode-normal = <0xc000>;
    mode-bootloader = <0xc000>;
    mode-recovery = <0xc000>;
    mode-charger = <0xc000>;
    mode-try-a = <0xa100>;
    mode-try-b = <0xb100>;
};
```

A panic or watchdog reset runs no reboot notifier, so `OD_STATE` keeps its boot-in-progress value. **An abnormal end is therefore detected without any NAND write.**

### 5.5 U-Boot boot decision

The decision is a pure function, `od_decide(inputs) → outputs`, in the board code, so host tests can cover it exhaustively.

```
E0  el = CurrentEL; el == 3 → diagnostics only, no bootm
E1  watchdog on (15 s, the driver's cap); fed while U-Boot works
E2  r = NONRST_REG2; rm = r[3:0]; st = r[15:8]; fc = r[19:16]; log WDT_STA
E3  VolUp = I2C4 0x08 reg 0xF0, (v & 0x0c) == 0x08, three samples 20 ms apart; an error counts as released
E4  NONRST_REG2[3:0] = 0
E5  rec = read_record() → active X, flags, max_fail (default 3) | no-record → X = A
E6  classify the previous boot:
      st ∈ {00, C0, invalid} → CLEAN, fc = 0
      st == Y1               → CLEAN, fc = 0, trial_req = Y
      st == X2 or X4         → ABNORMAL, fc = min(fc + 1, 15)
      st == Y3, Y ≠ X        → TRIAL_FAILED(Y), reason "trial-failed"
      st == Y3, Y == X       → ABNORMAL, fc += 1
E7  choose (first match wins):
      M1 rm == 3 or VolUp held ≥ 5 s → MANUAL: dev build prompt (+ boot-only fastboot), 30 s, then N1
      M2 VolUp pressed < 5 s          → TRY(other(X)), one-shot, reason "key"
      T1 trial_req = Y                → TRY(Y)
      F1 fc ≥ 2 · max_fail            → RECOVERY: dev build prompt; production N1, reason "both-failing"
      F2 fc ≥ max_fail, FALLBACK_ALLOWED, other(X) BOOTABLE → FALLBACK(other(X))
      N1 otherwise                    → NORMAL(X)
E8  write OD_STATE before any load: TRY → Y3, FALLBACK → Y4, NORMAL → X2; write fc
E9  read boot_<slot> → 0x48200000; check FIT hashes (and signature, required = "conf", from Phase 6)
      a failure in TRY → NORMAL(X) in the same boot, reason "trial-load-failed", state X2
      a failure in NORMAL → FALLBACK(other) if BOOTABLE, else RECOVERY
E10 /chosen fixups (section 5.6)
E11 watchdog at its maximum; bootm 0x48200000
```

**Watchdog hand-off [A].** U-Boot's driver caps the timeout at 15,984 ms, while the hardware maximum is about 31 s (Linux's `mtk_wdt` uses 31). Phase 1 measures the time from `bootm` until the kernel's watchdog driver probes.
- If that time is under 10 s, keep the cap.
- Otherwise, a patch lets U-Boot program the hardware maximum.

**Linux side.** The kernel forces its own command line, so these are kernel config options:
- `CONFIG_WATCHDOG_HANDLE_BOOT_ENABLED=y`, `CONFIG_WATCHDOG_OPEN_TIMEOUT=120`, `CONFIG_WATCHDOG_NOWAYOUT=y`.
- In a trial boot, the agent's health supervisor feeds the watchdog; BusyBox's unconditional feeder must not.
- **Commit** happens only when all of these hold within 300 s:
  - boot completed;
  - Wi-Fi associated, with a DHCP lease;
  - `sshd` alive;
  - an ESPHome API session from Home Assistant.

  The commit writes record seq+1 (`active = Y`, both slots `BOOTABLE`) with an atomic LEB change, then reads it back.
- **No commit by the deadline:** either an orderly reboot (`C0`, so the record still says X) or the supervisor stops feeding (`Y3`, a rollback).
- **Trial-aware stage-1 rescue.** In a trial (`/proc/device-tree/chosen/opendot,trial` is 1), the stage-1 rescue shell reboots after 120 s instead of feeding the watchdog forever. This is an OpenDot overlay on echo64's `stage1-init.sh`.

### 5.6 `/chosen` handoff under `CONFIG_CMDLINE_FORCE=y`

The kernel ignores U-Boot's `bootargs` for `/proc/cmdline`. U-Boot still writes `/chosen/bootargs` into the FDT, though, and `stage1-init.sh` reads `androidboot.slot_suffix` from `/sys/firmware/devicetree/base/chosen/bootargs` [S]. U-Boot therefore sets both of the following.

- **In `bootargs`:** `androidboot.slot_suffix=_a` or `_b`, for stage 1 as it is today.
- **`/chosen` properties** (`ft_board_setup()`):
  - `opendot,slot = "a" | "b"`;
  - `opendot,boot-reason = "normal" | "trial" | "key" | "trial-failed" | "trial-load-failed" | "fallback" | "manual" | "both-failing" | "no-record"`;
  - `opendot,trial = <0|1>`, `opendot,fail-count = <fc>`, `opendot,record-seq = <seq>`;
  - `opendot,uboot = "<version>"`.
- Watchdog settings such as `nowayout` are kernel config, never boot arguments.

### 5.7 Failure modes

| Failure | What happens | Result |
|---|---|---|
| Trial kernel panics | `panic=5` resets; `OD_STATE` is `Y3` | X boots, reason `trial-failed`; the panic log is in pstore |
| Kernel hangs before its watchdog driver probes | U-Boot's hardware watchdog fires | same |
| Userspace never opens the watchdog | the kernel stops feeding after the 120 s open timeout | same |
| Userspace up, but Wi-Fi or Home Assistant never healthy | no commit; reboot (`C0`) or no feeding (`Y3`) | X |
| Stage-1 rescue (empty or corrupt `system_Y`) | the trial-aware rescue reboots after 120 s | X |
| Cold power loss during a trial | power-on reset clears the scratch [A] | X; the agent reports "trial not committed" |
| Power loss during a commit | the atomic LEB change keeps the old copy or writes the new; the other copy is untouched | X or Y, both healthy |
| Power loss while Linux writes slot Y | update marker set; Y not `BOOTABLE` (W1) | X. A forced Y (Vol+) fails the FIT check and falls back in the same boot |
| One record copy corrupt | the other copy is used | no change |
| Both copies corrupt or missing | slot A, reason `no-record`; Linux rewrites both | safe if A boots |
| Committed slot crashes repeatedly | fc 1, 2, 3 → fallback to the other slot if `BOOTABLE`; at 6 → recovery | degraded, never an endless loop on one slot |
| U-Boot hangs reading NAND | the 15 s watchdog fires; `OD_STATE` is already `X2`, so fc goes up | fallback after 3 |
| Vol+ stuck or misread | the other slot boots, uncommitted; a bad FIT falls back | safe |
| BL2 or BL31 rewrites the scratch bits | caught by the Phase 1 survey; if it happens, the state reads as clean | only trial and fail-count information is lost |
| `uboot_*` itself broken | outside Design A; depends on BL2's own slot fallback (Q5) | **needs USB**, which is why `uboot_*` writes are for the development unit only |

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
| Booting U-Boot from RAM (Phases 1–3) | risky | `reviewer`, Echo lock, a written way back |
| First `cache` claim and record writes | very risky (boot metadata) | `risk-reviewer` |
| A second-stage U-Boot written into `boot_a` | very risky | `risk-reviewer`; development unit first |
| Writing `uboot_*`, flipping BL2's slot choice | very risky | `risk-reviewer` and Jakub; USB development unit only |
| Any change to `anti-rollback-version` | one-way | Jakub's explicit approval. The plan is to never do it |

**`echo1`** has no USB, so it never receives `uboot_*`, a `cache` record or a BL2 slot change unless Jakub writes in the thread that the unit may be lost. On `echo1`, only Phase 0 artefacts exist until Phase 6 has passed. Even then, a proposal for `echo1` needs Jakub's written approval, because it would remove TECHO5.

**The development unit** has USB and a 1.8 V UART0 at 921600 baud. Before any NAND write on it:
1. a full raw NAND dump including OOB, kept off-repo;
2. the USB RAM recovery path rehearsed once (echo64 BL2 RAM boot, then rewriting stock `uboot_*` from RAM Linux);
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
| **1: RAM bring-up** (development unit, `snand` disabled) | `u-boot.bin` as the kernel of echo64's RAM FIT (`ramboot`), through its Image header | All of these are recorded:<br>• UART banner, `CurrentEL`, `CNTFRQ` = 13 MHz, 512 MiB of DRAM; `bdinfo` window at or above `0x5C000000`<br>• Vol+ readable over I2C4; the watchdog resets the board<br>• **scratch survey:** a per-bit survival table for `0x20`/`0x24` across U-Boot `reset`, watchdog timeout, Linux `reboot`, panic, PSCI `SYSTEM_RESET` and power-on reset<br>• `mboot-params` dumped<br>• the SiP matrix (section 4.3)<br>• the RAM FIT boots Linux with `nproc` = 4 at EL2<br>• pstore survives a warm reset<br>• the time from `bootm` to the watchdog probe |
| **2: read-only UBI** (RAM U-Boot) | `snand` enabled, `mtk-snand` read path | • `ubi part ubi0 2048` attaches in `ro_mode`, and volumes and LEB counts match section 1.1<br>• SHA-256 of `uboot_a/b`, `tee1`, `boot_a/b`, `idme_nand`, `misc` and `cache` equals what read-only Linux reports<br>• 0 uncorrectable reads; erased-sector fixup exercised<br>• **raw NAND dump byte-identical before and after 50 attach cycles**<br>• attach takes ≤ 1.5 s |
| **3: end to end from RAM** | RAM U-Boot boots `boot_X` from NAND; Design A live; Linux writes the record (`risk-reviewer`) | • one normal boot, one trial, one commit and one rollback<br>• `/chosen` correct<br>• NAND changes only in `cache` LEB 0/1 and `userdata` |
| **4: first NAND U-Boot** (USB development unit) | **4a:** U-Boot as a second stage in `boot_a`, the stock `uboot_*` unchanged. **4b:** U-Boot in the BL2-inactive `uboot_*`, packed by `pack-uboot-fit.sh` with `anti-rollback-version = 2`, then BL2's slot choice flipped (`risk-reviewer` and Jakub) | • 20 consecutive cold boots<br>• switching back restores stock<br>• the USB recovery path re-tested after flashing |
| **5: fault injection** | every row of section 5.7, plus a sysrq crash in a trial, an early-hang kernel, the agent stopped, a wrong Wi-Fi key, an empty `system_Y`, a one-byte FIT corruption, an interrupted `ubiupdatevol`, garbage in one and in both LEBs, Vol+ short and long, `reboot bootloader`, 3× and 6× committed panics, random `OD_STATE`, and power cuts at 5 boot points | • every case ≥ 3 runs with the expected slot and reason<br>• **≥ 200 power cuts during commit, zero unbootable outcomes**<br>• raw NAND diff limited to Linux-owned regions |
| **6: dual-slot OpenDot** | both slots OpenDot; both `uboot_*` identical OpenDot builds; `tee`, `scp` and `mcupm` stock; FIT signature with `required = "conf"` (private key off-repo); optional U-Boot SiP instead of patch 0006 | • 50 alternating updates, all committed or rolled back correctly<br>• rollback triggered from Home Assistant<br>• weekly read-disturb scrub running |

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

Still open:

| # | Question | Needed before |
|---|---|---|
| Q2b | Does BL2 on an unlocked `cannoli` accept a FIT with a non-Amazon payload, and with which seal or signature? | Phase 4b |
| Q3 | Do TECHO5, Fire OS or their recovery modes mount or format `cache`? | Phase 3 |
| Q5 | How does BL2 choose between `uboot_a` and `uboot_b` (the slot priority in `misc`, the LEB-3 switch), and does it fall back to the other copy when one fails to load? | Phase 4b |
| Q6 | Which SPI-NAND part is in `cannoli`, and what are its `latch_lat` and `sample_delay`? | Phase 2 |
| Q7 | Which bits of `0x10007020`/`0x10007024` survive which reset types, and do BL2 or BL31 write them? | Phase 3 |
| Q8 | Entry EL and `CNTFRQ` at U-Boot entry, from BL2 and as a second stage | Phase 1 |
| Q9 | Does BL31 v1.6's PSCI `SYSTEM_RESET` work, or must reset always go through the watchdog? | Phase 1 |
| Q10 | Are I2C4's clocks and pinmux left on by BL2, so Vol+ works before the Phase 2 drivers exist? | Phase 1 |
| Q11 | The vendor U-Boot's read limit for `boot_a` (12,697,600 B by disassembly [S]) bounds a second-stage image. Does that matter if U-Boot alone is in that FIT? | Phase 4a |
| Q12 | What should a long Vol+ press do in a production build: a prompt, the other slot, or nothing? | Phase 5 |
| Q13 | `CLAUDE.md` forbids comments, but new source files need an `SPDX-License-Identifier` line. Jakub decides | first implementation PR |
