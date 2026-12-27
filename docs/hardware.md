# Hardware reference: Echo Dot 5th Gen (`cannoli`)

What is on the board, where it is wired, and how each fact is known. The other pages explain how OpenDot uses the hardware; when they disagree with this one about the hardware itself, fix whichever is wrong in the same pull request.

## Provenance

Every row carries one of these statuses:

| Status | Meaning |
|---|---|
| **Measured on HW** | Read by OpenDot on an Echo. The row names the unit. |
| **DTS / driver source** | Read from the device tree, a driver or a config on `main`. It says what the software expects, not that anyone saw it on a board. |
| **Upstream echo64** | A statement by echo64, in a patch that OpenDot ships or in [its README](https://github.com/b0bs0n/echo64/blob/c5a3c40e50f50790cf8690796d0ffc564b021ea9/README.md). Not repeated by OpenDot. |
| **Upstream TECHO5 (5.4)** | Reported for `cannoli` by [TECHO5](https://github.com/HuskerMinion/techo5) or [TECHO5 Dot](https://github.com/HuskerMinion/techo5-dot) under Amazon's 5.4 kernel. Not repeated by OpenDot. |
| **Upstream firebreak** | Reported by [firebreak](https://github.com/Gamer92000/firebreak). Not repeated by OpenDot. |
| **Unverified / unknown** | No evidence, or only an inference. The row says which. |

Units:
- **Bench unit:** the Echo that [Mainline U-Boot](mainline-uboot.md) calls the USB test unit. OpenDot boots on it from NAND (Measured on HW, [section 3.14](mainline-uboot.md#314-phase-5b-dual-slot-opendot-os-boot-verification-2026-12-18-p)). Its USB has been disconnected [since 2026-12-19](https://github.com/bzumik1/opendot/issues/1#issuecomment-7874071366), so it is now reached over Wi-Fi.
- **`echo1`:** the closed development Echo. It runs TECHO5; OpenDot has only read an [inventory](https://github.com/bzumik1/opendot/issues/1#issuecomment-7853041656) from it (Measured on HW).

Path shorthand:
- `echo64/` is `buildroot/board/cannoli/echo64/`.
- `cannoli.dts`, `common.dtsi` and `mt8519.dtsi` are `mt8519-amazon-cannoli.dts`, `mt8519-amazon-common.dtsi` and `mt8519.dtsi` in `echo64/dts/`.
- `patches/` is `echo64/patches/mt8519-612/`.

The pinned upstream commits are in [Upstream](upstream.md).

## 1. Models

| Codename | Product | Model | What differs | Status |
|---|---|---|---|---|
| `cannoli` | Echo Dot 5th Gen (2022) | C2N6L4 | The subject of this page | Upstream TECHO5 (5.4), `docs/hardware-cannoli.md` |
| `cheesecake` | Echo Dot 5th Gen with Clock | C4E8S3 (firebreak's guide calls it `AEOCZ`) | Same SoC and UBI volumes, plus a clock display behind the front panel. No device tree on `main` | Upstream firebreak, `docs/cheesecake.md` and the issue templates |
| `churro` | Echo Pop 1st Gen (2023) | C2H4R9 | Same SoC, other peripherals (below) | Upstream TECHO5 Dot, `docs/install-churro.md` |

`cannoli` and `churro` share `common.dtsi` and `patches/drivers/misc/cannoli-board-probe.c`. The probe has one table per board, so these parts in it belong to `churro` only (DTS / driver source, `churro_spec`):
- LED controllers `LP5018` and `AW21018`;
- amplifier `TAS5805M` (its other candidate, `MAX98396`, is also used on `cannoli`);
- microphone ADCs `TLV320ADC5120` and `ES7243L`, in pairs;
- the optional sensors `INA231` and `TMP108`. `cannoli_spec` lists no optional sensor.

## 2. SoC, CPU, clocks and NNA

| Item | Value | Status |
|---|---|---|
| SoC | MediaTek MT8519 | DTS / driver source: `compatible = "amazon,cannoli", "mediatek,mt8519"` |
| Board ID | The same on the bench unit and `echo1` | Measured on HW, [#1 inventory](https://github.com/bzumik1/opendot/issues/1#issuecomment-7853041656) |
| CPU | 4 × Cortex-A55, MPIDR `0x000`, `0x100`, `0x200`, `0x300`, started through PSCI | DTS / driver source: `mt8519.dtsi` |
| CPU bring-up | 4 CPUs online at EL2, `PSCIv1.1` | Measured on HW, bench unit ([section 3.12](mainline-uboot.md#312-phase-4b-first-nand-writes-and-cold-nand-boot)) |
| Interrupt controller | GICv3, distributor `0x0c000000`, redistributors `0x0c040000` | DTS / driver source: `mt8519.dtsi` |
| CPU supply | `VPROC` of the MT6395 for all four cores | DTS / driver source: `common.dtsi` |
| CPU frequencies (OPPs) | Not in any device tree. `performance-controller@10bd10` (`mediatek,cpufreq-hw`) reads the table that firmware leaves in its registers. echo64 reports 0.6 to 1.8 GHz; OpenDot has not recorded the table | DTS / driver source for the mechanism; Upstream echo64 for the range |
| Fixed clocks | 26 MHz, 13 MHz, 32.768 kHz | DTS / driver source: `mt8519.dtsi` |
| Architected timer | 13 MHz: `CNTFRQ_EL0` reads 13,000,000 after a NAND boot | Measured on HW, bench unit ([section 3.12](mainline-uboot.md#312-phase-4b-first-nand-writes-and-cold-nand-boot)) |
| `univpll` | 2496 MHz, so `univpll3_d4`, the I2C source clock, is 124.8 MHz | Measured on HW, bench unit ([section 2.3](mainline-uboot.md#23-clock-gates-and-pinmux-from-echo64s-linux-drivers-s)) |
| Audio DSP | `adsp` memory, `dsppll` and three ADSP power domains exist. The mainline audio path does not use the DSP | DTS / driver source: `common.dtsi`, `patches/drivers/clk/mediatek/clk-mt8519.c`, `patches/drivers/pmdomain/mediatek/mt8519-pm-domains.h` |

### Thermal

| Item | Value | Status |
|---|---|---|
| Sensor block | `thermal@1100b000`, read through `auxadc: adc@11001000`. The driver reads the eFuse calibration through OP-TEE. It uses defaults when the fuses are not calibrated or the read fails; without an OP-TEE device it defers its probe instead | DTS / driver source: `mt8519.dtsi`, patch `0010` |
| Zones | One, `cpu-thermal`. Polled every 1000 ms, every 250 ms while passive cooling is active | DTS / driver source: `common.dtsi` |
| Trip points | Passive at 85 °C (throttles all four CPUs), critical at 105 °C, 2 °C hysteresis | DTS / driver source: `common.dtsi` |
| Temperatures in use | The reading changes, and peaked at 33.934 °C during one agent test. Nothing is recorded under sustained load | Measured on HW, bench unit ([change](https://github.com/bzumik1/opendot/issues/1#issuecomment-7876235801), [peak](https://github.com/bzumik1/opendot/issues/1#issuecomment-7876511174)) |

### Neural accelerator (NNA)

| Item | Value | Status |
|---|---|---|
| Marketing name | Amazon sells the Echo Dot 5th Gen with an "AZ2 Neural Edge" processor. No source on `main` ties that name to the MT8519 | Unverified / unknown |
| Presence | The clock driver has an `nnapll` and the muxes `ip0_nna_sel` and `ip1_nna_sel`; the power domain driver has `ip0` and `ip1`. That is evidence of an accelerator in silicon, not proof that it works | DTS / driver source: `patches/drivers/clk/mediatek/clk-mt8519.c`, `mt8519-pm-domains.h` |
| Registers, interrupts, instruction set | No device tree node on `main` | Unverified / unknown |
| Driver | None on `main`. The work is tracked in [#21](https://github.com/bzumik1/opendot/issues/21) and has not been verified on hardware | Unverified / unknown |

## 3. Memory and storage

### DRAM

| Item | Value | Status |
|---|---|---|
| Size | 512 MiB at `0x40000000` | DTS / driver source. The inventory found 512 MiB on `echo1` too ([#1](https://github.com/bzumik1/opendot/issues/1#issuecomment-7853041656)). U-Boot's `opendot-dram` repeats the device tree's size, so it is not a separate measurement |
| Left to Linux | `MemTotal` 483,384 kB with the RAM test build | Measured on HW, bench unit ([section 3.9](mainline-uboot.md#39-phase-3-ram-linux-build-phase3-ram-linux)) |
| Type, speed, manufacturer | Not recorded | Unverified / unknown |

Reserved memory. Every range is `no-map`, and every row is DTS / driver source (`common.dtsi`):

| Node | Start | Size | Status |
|---|---|---|---|
| `atf-logbuf` | `0x42fc0000` | `0x40000` | DTS / driver source |
| `atf` | `0x43000000` | `0x30000` | DTS / driver source |
| `optee` | `0x43040000` | `0x300000` | DTS / driver source |
| `mboot-params` | `0x44400000` | `0x10000` | DTS / driver source |
| `ramoops` | `0x44410000` | `0xe0000` | DTS / driver source; also Measured on HW, bench unit (Linux registers it) |
| `minidump` | `0x444f0000` | `0x10000` | DTS / driver source |
| `mrdump-cb` | `0x44500000` | `0x2000` | DTS / driver source |
| `kedump` | `0x44502000` | `0x10000` | DTS / driver source |
| `tinysys` | `0x48000000` | `0xe0000` | DTS / driver source |
| `tinysys-ipc-rx` | `0x480e0000` | `0x10000` | DTS / driver source |
| `tinysys-ipc-tx` | `0x480f0000` | `0x10000` | DTS / driver source |
| `adsp` | `0x50000000` | `0xf00000` | DTS / driver source |

Who owns each range is in [section 4.1 of Mainline U-Boot](mainline-uboot.md#41-reserved-memory-mt8519-amazon-commondtsi-s).

### NAND

**There is no eMMC.** The only MMC host in the device tree is `mmc1`, which is the SDIO link to the Wi-Fi module and is marked `no-mmc` and `no-sd` (DTS / driver source). TECHO5 also reports none (Upstream TECHO5 (5.4)).

| Item | Value | Status |
|---|---|---|
| Part | Micron `MT29F4G01ABBFD`, SPI-NAND, 512 MiB, ID `2c 35` | Measured on HW, bench unit ([section 3.8](mainline-uboot.md#38-phase-2-usb-diagnostic-build-phase2-ro-ubi)) and `echo1` ([#1 inventory](https://github.com/bzumik1/opendot/issues/1#issuecomment-7853041656)) |
| Supply | 1.8 V part | DTS / driver source: U-Boot `micron.c`, cited in [section 2.2](mainline-uboot.md#22-the-mtk-snand-port) |
| Geometry | 256 KiB blocks, 4096-byte pages, 256 bytes OOB | Measured on HW, bench unit ([section 3.9](mainline-uboot.md#39-phase-3-ram-linux-build-phase3-ram-linux)) |
| Sub-page | 2048 bytes in Linux. OpenDot U-Boot's driver has no sub-page support | DTS / driver source: patch `0011`, [section 1.1](mainline-uboot.md#11-ubi-geometry-s-arithmetic-checked) |
| ECC | 24 bits per 1024 bytes, done by the SoC and not by the chip | Measured on HW, bench unit ([section 3.9](mainline-uboot.md#39-phase-3-ram-linux-build-phase3-ram-linux)) |
| Controller | SNFI `0x11018000`, ECC engine `0x11019000`, 52 MHz, 4 data lines | DTS / driver source: `mt8519.dtsi`, `common.dtsi` |
| Bad blocks | 0 on both units | Measured on HW, bench unit and `echo1` ([#1 inventory](https://github.com/bzumik1/opendot/issues/1#issuecomment-7853041656)) |

Partitions. The table is the same on both units (Measured on HW, [#1 inventory](https://github.com/bzumik1/opendot/issues/1#issuecomment-7853041656)); the offsets come from `common.dtsi`:

| MTD | Name | Offset | Size | Status |
|---|---|---|---|---|
| 0 | `brhgptlk_0` | `0x00000000` | `0x40000` | DTS / driver source |
| 1 | `reserve_0` | `0x00040000` | `0xc0000` | DTS / driver source |
| 2 | `brhgptlk_1` | `0x00100000` | `0x40000` | DTS / driver source |
| 3 | `reserve_1` | `0x00140000` | `0xc0000` | DTS / driver source |
| 4 | `brhgptlk_2` | `0x00200000` | `0x40000` | DTS / driver source |
| 5 | `reserve_2` | `0x00240000` | `0xc0000` | DTS / driver source |
| 6 | `brhgptlk_3` | `0x00300000` | `0x40000` | DTS / driver source |
| 7 | `ubi0` | `0x00340000` | `0x1fac0000` | DTS / driver source |
| none | vendor bad-block table, 8 blocks | `0x1fe00000` | `0x200000` | DTS / driver source (comment in `common.dtsi`) |

`brhgptlk_*` holds four copies of BL2 (DTS / driver source, [section 1](mainline-uboot.md#1-component-ownership)). echo64's device tree leaves `ubi0` writable; OpenDot's `mt8519-amazon-cannoli-ro.dts` makes all eight partitions read-only (DTS / driver source).

UBI: 2027 blocks, LEB size 258,048 bytes, VID header at 2048, 17 volumes. All of it is Measured on HW, on the bench unit ([section 1.1](mainline-uboot.md#11-ubi-geometry-s-arithmetic-checked)); `echo1` has the same volumes, IDs and sizes ([#1 inventory](https://github.com/bzumik1/opendot/issues/1#issuecomment-7853041656)).

| ID | Volume | LEBs | Status |
|---|---|---|---|
| 0, 1 | `uboot_a`, `uboot_b` | 4 each | Measured on HW |
| 2, 3 | `tee1`, `tee2` | 3 each | Measured on HW |
| 4 | `idme_nand` | 1 | Measured on HW |
| 5 | `persist` | 20 | Measured on HW |
| 6 | `misc` | 1 | Measured on HW |
| 7, 8 | `boot_a`, `boot_b` | 53 each | Measured on HW |
| 9, 10 | `system_a`, `system_b` | 508 each | Measured on HW |
| 11 | `cache` | 20 | Measured on HW |
| 12 | `userdata` | 791 | Measured on HW |
| 13, 14 | `mcupm_a`, `mcupm_b` | 2 each | Measured on HW |
| 15, 16 | `scp_a`, `scp_b` | 5 each | Measured on HW |

## 4. Board variants and probing

Amazon fitted different parts in three places. Both units OpenDot has looked at carry the same set.

| Slot | Candidates (DTS / driver source) | Bench unit (Measured on HW) | `echo1` (Measured on HW) | echo64's unit (Upstream echo64) |
|---|---|---|---|---|
| Microphone ADC | `TLV320ADC5140` at `0x4c`, or `AK5704` at `0x10` | `TLV320ADC5140` | `TLV320ADC5140` | `AK5704` |
| Speaker amplifier | `MAX98396` at `0x38`, or `TAS2764` at `0x3e` | `MAX98396`, revision `0x41` | `MAX98396` | `MAX98396` |
| LED ring controller | `LP5036` or `IS31FL3246`, both at `0x31` | `LP5036` | `LP5036` | `IS31FL3246` |

Evidence for the bench unit: [driver binding](https://github.com/bzumik1/opendot/issues/1#issuecomment-7864813638) and [the amplifier's revision](https://github.com/bzumik1/opendot/issues/1#issuecomment-7886225560). For `echo1`: [the read-only inventory](https://github.com/bzumik1/opendot/issues/1#issuecomment-7853041656), taken under TECHO5.

The candidates come from `cannoli.dts`. TECHO5 also reports boards with a `TAS2764` (Upstream TECHO5 (5.4)). OpenDot has never run on an `AK5704`, `TAS2764` or `IS31FL3246` board. Which board revision carries which part is Unverified / unknown.

### What `cannoli-board-probe` does

All of this is DTS / driver source, `patches/drivers/misc/cannoli-board-probe.c`. The candidates and `/sound` start as `disabled`. The driver waits (`-EPROBE_DEFER`) until every I2C bus it needs is up, picks one candidate per slot, enables its node, points `/sound` at the chosen codecs and then enables `/sound`. After its test it keeps `led_power` on for an `LP5036` and `reset_adc` on for a `TLV320ADC5140`, because their mainline drivers do not control those rails. If a rail cannot be turned on, it carries on without a warning, and the test can then end in the fallback below.

| Slot | Test | When nothing matches | Status |
|---|---|---|---|
| LED ring | Turns on the `led_power` rail and reads `c0`, `c1` and `l1` from registers `0x00`, `0x01` and `0x03` at `0x31`. It is an `LP5036` when all three reads succeed, `(c0 & ~0x40) == 0`, `(c1 & 0xfc) == 0x3c` and `(l1 & 0xf0) == 0` | Picks `IS31FL3246`, also when the chip does not answer at all | DTS / driver source |
| Amplifier | Drives the reset line (PIO 46) high, then reads one byte at `0x38` and, without an answer, at `0x3e`. The first ACK wins | Picks `MAX98396` | DTS / driver source |
| Microphone ADC | Turns on the `reset_adc` rail (CPLD line 9), then reads one byte at `0x10` and, without an answer, at `0x4c`. The first ACK wins | Picks `AK5704` | DTS / driver source |

**The fallback is silent** (DTS / driver source). It logs the same `detected …` line as a real match, with no warning. So the log means different things for different parts:

| Log line | What it proves | Status |
|---|---|---|
| `detected mic ADC: TI TLV320ADC5140`, `detected speaker amp: TI TAS2764`, `detected LED ring: TI LP5036` | The chip answered. These three can only come from a match | DTS / driver source |
| `detected mic ADC: AKM AK5704`, `detected speaker amp: Maxim MAX98396`, `detected LED ring: ISSI IS31FL3246` | Nothing on its own. The chip may be there, or the bus may be dead | DTS / driver source |

To identify a board:
1. Read the three `detected …` lines in `dmesg`.
2. For a fallback part, look for a second proof. `ring 0x31 regs: …` shows only that something answered the first ring read, not that it is an `IS31FL3246`. For a codec, look for its own driver reading the chip, such as the revision the `MAX98396` driver reports.
3. Check that the card `mt-snd-card` registered.

An ACK also proves only that something answers at that address, not which chip it is. Only the ring test looks at register contents.

## 5. I2C buses, GPIOs and the CPLD

### I2C

| Bus | Controller | Pins (SCL, SDA) | Address | Device | Status |
|---|---|---|---|---|---|
| `i2c0` | `0x10019100` | 52, 53 | `0x31` | LED ring: `LP5036` or `IS31FL3246` | DTS / driver source; `LP5036` Measured on HW, both units |
| `i2c1` | `0x1001c100`, 1 MHz | 54, 55 | `0x62` | MT6395 PMIC | DTS / driver source |
| `i2c2` | `0x10013100` | none | none | Not wired on `cannoli`; `cannoli.dts` deletes the node | DTS / driver source |
| `i2c3` | `0x11007000` | 94, 95 | `0x38` | Amplifier `MAX98396` | DTS / driver source; Measured on HW, both units |
| `i2c3` | | | `0x3e` | Amplifier `TAS2764`, the alternative | DTS / driver source |
| `i2c4` | `0x11008000` | 5, 4 | `0x08` | Button and mute CPLD | DTS / driver source; Measured on HW, both units |
| `i2c4` | | | `0x4c` | Microphone ADC `TLV320ADC5140` | DTS / driver source; Measured on HW, both units |
| `i2c4` | | | `0x10` | Microphone ADC `AK5704`, the alternative | DTS / driver source |
| `i2c4` | | | `0x39` | `TSL2540` light sensor | DTS / driver source |

**Linux numbers the buses differently.** The device tree has no `i2c` aliases and `i2c2` is gone, so under OpenDot's kernel the ADC on `i2c4` is `3-004c` (Measured on HW, bench unit, [Microphones](mic.md#what-is-known-and-how)). Under Amazon's kernel it is `4-004c` (Upstream TECHO5 (5.4)). This page uses the device tree names.

### SoC GPIOs

Pin functions come from the `pinmux` values in `cannoli.dts` and `common.dtsi`, decoded with `patches/drivers/pinctrl/mediatek/pinctrl-mtk-mt8519.h`.

| Pin | Use | Status |
|---|---|---|
| 4, 5 | `i2c4` SDA, SCL | DTS / driver source |
| 7 | Input in the audio pin group (`pin_cmd_irq`); what drives it is not stated | DTS / driver source |
| 22–27 | SPI-NAND | DTS / driver source |
| 41 | **Action button**, active-low | DTS / driver source |
| 46 | Amplifier reset, shared by both candidates; low holds the chip in reset | DTS / driver source |
| 49 | MT6395 interrupt | DTS / driver source |
| 52, 53 | `i2c0` SCL, SDA | DTS / driver source |
| 54, 55 | `i2c1` SCL, SDA | DTS / driver source |
| 56–59 | Microphone TDM in: BCLK, LRCK, MCLK, data | DTS / driver source |
| 64 | `led_power`, the LED ring supply, active-high | DTS / driver source |
| 68 | Wi-Fi module reset, active-low | DTS / driver source |
| 73–76 | PCM TX, RX, WS, CLK; what they connect to is not stated | DTS / driver source |
| 77–80, 81, 82 | SDIO data 3 to 0, clock, command | DTS / driver source |
| 86 | CPLD interrupt, both edges | DTS / driver source |
| 87, 88, 93 | Speaker I2S out: LRCK, BCLK, data | DTS / driver source |
| 94, 95 | `i2c3` SCL, SDA | DTS / driver source |

### CPLD (`amzn,cpld45575`, `i2c4` address `0x08`)

A custom logic chip that reports the buttons and the mute latch and resets the ADC. Lines and registers are from `patches/include/dt-bindings/gpio/amzncpld-gpio.h` and `patches/drivers/gpio/gpio-amzncpld.c`.

| Line | Name | Function | Status |
|---|---|---|---|
| 0 | `BTN_VOL_DN_L` | **Volume down** (Vol−), active-low | DTS / driver source |
| 1 | `BTN_VOL_UP_L` | **Volume up** (Vol+), active-low | DTS / driver source |
| 2 | `BTN_ACT_L` | Action button of the four-button `cpld45165`. Reading it on `cpld45575` returns `-EINVAL`; `cannoli` has Action on PIO 41 | DTS / driver source |
| 3 | `BTN_MUTE_L` | **Mute button**, active-low | DTS / driver source |
| 4 | `MUTE_STATE_L` | **Mute state**: the latch, active-low | DTS / driver source |
| 5 | `INT_STATUS` | External interrupt status | DTS / driver source |
| 6 | `MUTE_STATE` | Defined, but reading it returns `-EINVAL` | DTS / driver source |
| 7 | `SW_MUTE_SET` | **Software mute set**, the only mute output | DTS / driver source |
| 8 | `MUTE_PWM_L` | Read-only in the driver. Taken to be the **mute LED** signal (section 8) | DTS / driver source for the line; the LED is Unverified / unknown, inferred from the name |
| 9 | `ADC_RST` | Drives the `reset_adc` rail, active-high | DTS / driver source |

| Register | Bits on `cpld45575` | Status |
|---|---|---|
| `0xF0` | Inputs, active-low: 1 mute button, 2 Vol+, 3 Vol−. The driver names a mask for bit 4, the external interrupt, but never reads it here | DTS / driver source; what bit 4 means here is Unverified / unknown |
| `0xF1` | 5 `MUTE_STATE_L` | DTS / driver source |
| `0xF2` | 4 external interrupt status | DTS / driver source |
| `0xF3` | `reg_mute`: named in the driver, never accessed | DTS / driver source |
| `0xF4` | 0 interrupt clear, 1 `SW_MUTE_SET`, 2 `ADC_RST` direction, 3 `ADC_RST` value, 6 external interrupt mask | DTS / driver source |
| `0xF5` | Interrupt flags: 0 mute state changed, 1 mute button, 2 Vol+, 3 Vol−, 4 external | DTS / driver source |
| `0xF6` | 5 `MUTE_PWM_L` | DTS / driver source |

- With all buttons released, `0xF0` reads `0x1e` (Measured on HW, bench unit, [section 3.8](mainline-uboot.md#38-phase-2-usb-diagnostic-build-phase2-ro-ubi)). No raw register reading with a button held is recorded; that Linux reports a press as a press (section 8) agrees with active-low.
- Reading `ADC_RST` back returns bit 2 of `0xF4`, the direction, not bit 3, the value (DTS / driver source).

## 6. Audio

The capture path in detail, with the evidence for each step, is in [Microphones](mic.md).

### Microphones

| Item | Value | Status |
|---|---|---|
| Count | 3 physical microphones on a 4-channel ADC. Channel 3 is unwired; the fourth position, `MK3`, is unpopulated | Upstream TECHO5 (5.4) |
| Positions | Channel 0 front-right (between Vol+ and Mute), channel 1 front-left (between Mute and Vol−), channel 2 rear-left (between Vol− and Action). The two legs are about 22.5 mm | Upstream TECHO5 (5.4) |
| Link | `ETDM1_IN`, 96 kHz, 4 slots of 32 bits, `dsp_b`, inverted BCLK, 24.576 MHz MCLK from the SoC. The ADC drives BCLK and LRCK | DTS / driver source: `cannoli.dts` |
| Capture device | `UL9`, PCM device 9 of `mt-snd-card` | Measured on HW, bench unit: [the device registers](https://github.com/bzumik1/opendot/issues/1#issuecomment-7864813638) |
| Capture under OpenDot | Works on the `TLV320ADC5140` board. In a quiet room channels 0 to 2 were 19.0 to 19.5 dB above channel 3, and 15.6 to 16.2 dB in a second run; channels 4 and 5 were zero with nothing playing. That fits the table below, but does not show which microphone is which | Measured on HW, bench unit ([first](https://github.com/bzumik1/opendot/issues/1#issuecomment-7911258536), [second](https://github.com/bzumik1/opendot/issues/1#issuecomment-7912335073)) |
| Microphone type and part number | Not recorded | Unverified / unknown |
| Response above 20 kHz | TECHO5's motion detection plays a tone between 28 and 40 kHz and hears it with these microphones, so some of it gets through. The level is not published | Upstream TECHO5 (5.4); not measured by OpenDot |

`UL9` channels. The mixer switches that route them are off when idle, as are the ADC's four output enables (Measured on HW, bench unit, [#1](https://github.com/bzumik1/opendot/issues/1#issuecomment-7908383357)):

| UL9 channel | `TLV320ADC5140` board | `AK5704` board | Content | Status |
|---|---|---|---|---|
| 0 | `O26` ← `I42` | `O26` ← `I45` | Microphone 0 | Upstream TECHO5 (5.4); the switches are DTS / driver source |
| 1 | `O27` ← `I43` | `O27` ← `I44` | Microphone 1 | Upstream TECHO5 (5.4); the switches are DTS / driver source |
| 2 | `O28` ← `I44` | `O28` ← `I43` | Microphone 2 | Upstream TECHO5 (5.4); the switches are DTS / driver source |
| 3 | `O29` ← `I45` | `O29` ← `I42` | Unwired | Upstream TECHO5 (5.4); the switches are DTS / driver source |
| 4, 5 | `O30` ← `I40`, `O31` ← `I41` | the same | **DL2 loopback**: the digital playback before the amplifier, in the same frames as the microphones | Upstream TECHO5 (5.4); the switches are DTS / driver source |

### Speaker

| Item | Value | Status |
|---|---|---|
| Link | `ETDM2_OUT`, 96 kHz, 2 channels, 32 bits, I2S | DTS / driver source: `cannoli.dts` |
| Playback device | `DL2`, PCM device 1. It reaches the amplifier through `O04` ← `I40` and `O05` ← `I41`, both off when idle | DTS / driver source: `patches/sound/soc/mediatek/mt8519/`; the idle state is Measured on HW, bench unit ([#1](https://github.com/bzumik1/opendot/issues/1#issuecomment-7908383357)) |
| Amplifier supplies | `AVDD`, `DVDD` and `DVDDIO` from `VIO18` (1.8 V) | DTS / driver source: `cannoli.dts`, `MAX98396` node |
| Speaker supply voltage | The device tree describes none | Unverified / unknown |
| Speaker driver: impedance, rated power, excursion | Not recorded | Unverified / unknown |
| Playback under OpenDot | Not tried, so the DL2 loopback is untested too | Unverified / unknown |

**`main` has no volume or power limit for the speaker.** No device tree property, script or patch on `main` sets one (DTS / driver source). Limits are proposed in draft [PR #26](https://github.com/bzumik1/opendot/pull/26), which is open and not merged. Until it or something like it lands, treat playback at any volume as untested and able to damage the speaker.

## 7. Wi-Fi and Bluetooth

| Item | Value | Status |
|---|---|---|
| Chip | MediaTek MT7663, Wi-Fi and Bluetooth, on SDIO | DTS / driver source: drivers `mt7663s` and `btmtksdio`; `mt7663s` running is Measured on HW, bench unit ([Buildroot](buildroot.md#verified-by-echo64-and-unverified-here)) |
| Host | `mmc1` at `0x11240000`, 4 bits, up to SDR104 and 200 MHz, 1.8 V signalling | DTS / driver source: `common.dtsi` |
| Reset | PIO 68, active-low, asserted for at least 100 ms before power-up; a 200 ms wait follows its release | DTS / driver source: `common.dtsi`, patch `0015` |
| Firmware | `mediatek/mt7663pr2h.bin` and `mediatek/mt7663_n9_v3.bin` from linux-firmware, downloaded at build time and never committed | DTS / driver source: [Upstream](upstream.md) |
| Antenna chains | 1×1 on chain 1 (`WF1`). Chain 0 (`WF0`) is unpopulated, so mainline's default of chain 0 hears nothing | Upstream echo64, patch `0009` |
| Wi-Fi works | Associates in 4 to 6 s and carries SSH | Measured on HW, bench unit ([Buildroot](buildroot.md#verified-by-echo64-and-unverified-here)) |
| Bluetooth controller | `hci0` appears on `btmtksdio` with no rfkill block | Measured on HW, bench unit ([#1](https://github.com/bzumik1/opendot/issues/1#issuecomment-7888849449)) |
| Bluetooth radio and pairing | echo64 reports Bluetooth verified with `btmtksdio`, BlueZ and bluez-alsa, and does not mention pairing. OpenDot has tested neither | Upstream echo64 |
| Module marking, antenna type and placement, whether Bluetooth shares the antenna | Not recorded | Unverified / unknown |

## 8. LEDs, buttons and the mute latch

### LED ring

| Item | Value | Status |
|---|---|---|
| LEDs | 12 RGB modules, 36 channels | DTS / driver source; 12 `LP5036` modules registered is Measured on HW, bench unit ([#1](https://github.com/bzumik1/opendot/issues/1#issuecomment-7864813638)) |
| Supply | `led_power`, switched by PIO 64 | DTS / driver source |
| Name to controller module | `ledmod_0` to `ledmod_8` are modules 3 to 11; `ledmod_9` to `ledmod_11` are modules 0 to 2. The same for both controllers | DTS / driver source: `cannoli.dts` |
| Colour order in each module | Output 0 green, 1 red, 2 blue | DTS / driver source: `cannoli.dts` |
| Physical position | `ledmod_0` sits over the power socket, and the numbers run clockwise seen from above | Upstream TECHO5 (5.4). OpenDot has not lit the ring |

### Buttons

| Button | Wired to | Linux input | Status |
|---|---|---|---|
| Vol+ | CPLD line 1 | key 115, `KEY_VOLUMEUP` | DTS / driver source |
| Vol− | CPLD line 0 | key 114, `KEY_VOLUMEDOWN` | DTS / driver source |
| Action | PIO 41 | key 138, `KEY_HELP` | DTS / driver source |
| Mute | CPLD line 3 | key 113, `KEY_MUTE` | DTS / driver source |
| Mute state, not a button | CPLD line 4 | switch 14, `SW_MUTE_DEVICE` | DTS / driver source |

All five report correctly in Linux on the bench unit: press and release for [115, 114 and 138](https://github.com/bzumik1/opendot/issues/1#issuecomment-7889097747) and for [113, with the switch](https://github.com/bzumik1/opendot/issues/1#issuecomment-7889177322) (Measured on HW).

### Mute latch

The mute button changes a latch in hardware, and software sees the result (Upstream TECHO5 (5.4)). OpenDot has measured the result, not the mechanism.

| Item | Value | Status |
|---|---|---|
| Reading the latch | `MUTE_STATE_L`, CPLD line 4, active-low. **The switch reads 1 while muted**: two presses gave 0, 1, 0 with the top light off, on, off | DTS / driver source for the line; the reading is Measured on HW, bench unit ([#1](https://github.com/bzumik1/opendot/issues/1#issuecomment-7912335073)) |
| Capture while muted | All six `UL9` channels are digital zero, and sound returns after unmuting | Measured on HW, bench unit ([#1](https://github.com/bzumik1/opendot/issues/1#issuecomment-7912335073)) |
| Does the latch cut the microphones itself? | TECHO5 says the button's press cuts them in hardware before software sees the key. OpenDot's zeros do not prove it: they could also come from the ADC or its clock stopping. The latency is not known | Upstream TECHO5 (5.4); the mechanism is Unverified / unknown |
| Muting from software | `SW_MUTE_SET`, CPLD line 7. Amazon's 5.4 driver pulses it for 50 ms | Line is DTS / driver source; the pulse is Upstream TECHO5 (5.4) |
| Unmuting from software | Not possible through Amazon's driver: only the button releases the latch | Upstream TECHO5 (5.4) |
| OpenDot's use of `SW_MUTE_SET` | None. No device tree node or program on `main` drives it | DTS / driver source |
| Mute LED | A light on top follows the latch, and the ring's LED attributes in Linux [do not change](https://github.com/bzumik1/opendot/issues/1#issuecomment-7891409473) with it. That `MUTE_PWM_L`, CPLD line 8, drives this light is inferred from its name | The light is Measured on HW, bench unit; the link to `MUTE_PWM_L` is Unverified / unknown |

`SW_MUTE_SET` asks for a mute, `MUTE_STATE_L` reports one. Code that needs to know whether the microphones are cut must read `MUTE_STATE_L` and never assume it from what it wrote.

## 9. Sensors, and what is not there

| Item | On `cannoli`? | Status |
|---|---|---|
| Ambient light | Yes: `TSL2540`, `i2c4` address `0x39`, driver from patch `0013`. Both raw channels read zero throughout one test, so a response to light is not shown | DTS / driver source; the readings are Measured on HW, bench unit ([#1](https://github.com/bzumik1/opendot/issues/1#issuecomment-7876235801)) |
| SoC temperature | Yes: `cpu-thermal` (section 2) | DTS / driver source |
| Board temperature | Probably a thermistor. TECHO5 reads the NTC thermal zone nearest the room under Amazon's kernel. OpenDot's device tree has no node for it, and its ADC channel is not known | Upstream TECHO5 (5.4) |
| `TMP108` temperature sensor | Not described for `cannoli`: it is an optional part of `churro` and appears only in `churro_spec` of the board probe | DTS / driver source; that `cannoli`'s board lacks one is Unverified / unknown |
| `INA231` power monitor | The same as `TMP108` | DTS / driver source; that `cannoli`'s board lacks one is Unverified / unknown |
| Accelerometer (tap to snooze) | echo64 lists one as hardware it has not wired up. Nothing on `main` describes it, and its part, bus and address are not known | Upstream echo64 for its presence; the rest is Unverified / unknown |
| Motion or occupancy sensor | No dedicated part is known. Presence detection is software: a tone between 28 and 40 kHz from the speaker, heard by the normal microphones | Upstream TECHO5 (5.4). Never tried on OpenDot |
| Clock display (LED matrix) | No. Only `cheesecake` has one, behind its front panel | Upstream firebreak and echo64 |
| eMMC | No (section 3) | DTS / driver source; Upstream TECHO5 (5.4) |

## 10. Power, USB, UART and the board

### Power

| Item | Value | Status |
|---|---|---|
| Input | 15 V from the supplied adapter | Upstream TECHO5 (5.4); not measured by OpenDot |
| Input current, 15 V to PMIC conversion, speaker rail | Not recorded | Unverified / unknown |
| PMIC | MediaTek MT6395, `i2c1` address `0x62`, interrupt on PIO 49 | DTS / driver source: `common.dtsi` |
| `mt6395_buck1`, `VPROC` | 0.6 to 1.39375 V, CPU cores | DTS / driver source |
| `mt6395_buck2`, `AVDD2` | 1.1 V | DTS / driver source |
| `mt6395_buck3`, `VIO18` | 1.8 V | DTS / driver source |
| `mt6395_buck4`, `VIO33` | 3.3 V | DTS / driver source |
| `mt6395_ldo1` | 1.2 V | DTS / driver source |
| Wi-Fi supplies | `sdio_power` 3.3 V and `sdio_io` 1.8 V are fixed regulators with no control line; which rail feeds them is not stated | DTS / driver source |
| Power draw | Not recorded | Unverified / unknown |

No meter reading of any rail is recorded (Unverified / unknown).

### USB

| Item | Value | Status |
|---|---|---|
| Controller | `ssusb` at `0x11211000`, peripheral only, limited to high speed, VBUS forced on | DTS / driver source: `common.dtsi` |
| Link | High speed, 480 Mb/s | Measured on HW, bench unit ([section 3.7](mainline-uboot.md#37-phase-1-usb-build-as-implemented)) |
| Connector | None on the case. `GND`, `D-` and `D+` are pads in a 3×3 matrix under the rubber foot | Upstream TECHO5 (5.4) and firebreak |
| Pad positions | `GND` is the centre pad. With the `FLEX SIDE` print at the top, `D-` is directly below it and `D+` is the corner to the left of `D-` | Upstream firebreak, `docs/cannoli.md` |
| Wired on the bench unit | During bring-up `GND`, `D-` and `D+` only, with the board on its own adapter. [Disconnected since](https://github.com/bzumik1/opendot/issues/1#issuecomment-7874071366); whether the leads are still soldered is not recorded | Measured on HW, bench unit ([section 3.7](mainline-uboot.md#37-phase-1-usb-build-as-implemented)) |
| Wired on `echo1` | Nothing; the case is closed | Measured on HW ([echo1 without USB](echo1-no-usb.md)) |

### UART

| Item | Value | Status |
|---|---|---|
| Controller | `UART0` at `0x11002000`, 921600 baud, 8n1, the kernel's `ttyS0` | DTS / driver source: `common.dtsi` |
| Pins | The device tree sets none and inherits the loader's choice. The SoC can route `UART0` to three pin pairs | DTS / driver source: `mt8519.dtsi`, `pinctrl-mtk-mt8519.h` |
| Signal level | Expected to be 1.8 V; not measured | Unverified / unknown |
| Test pad on the board | Location not recorded | Unverified / unknown |
| Wired on a unit | **On neither.** The bench unit had only USB, and `echo1` has nothing | Measured on HW ([section 3.7](mainline-uboot.md#37-phase-1-usb-build-as-implemented)) |

So the SoC and the device tree have a serial console, and no OpenDot unit can show it. Logs come over SSH, `ramoops` or, with USB connected, the USB gadget serial port.

### Board

| Item | Value | Status |
|---|---|---|
| PCB revision, bench unit | Not recorded | Unverified / unknown |
| PCB revision, `echo1` | Not recorded. Its parts are (section 4) | Unverified / unknown |
| Functions of the other six pads of the 3×3 matrix | Not recorded | Unverified / unknown |
