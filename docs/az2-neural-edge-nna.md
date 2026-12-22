# The neural accelerator of the MT8519 (AZ2 Neural Edge)

**Status, 22 December 2026: research only. Nothing here runs on an Echo, no driver is in the image, and no Echo was contacted for this document.** Everything below comes from published source code or from a compile on a development host. No register of the accelerator was read.

## Result

| Question | Answer |
|---|---|
| What is it? | Two instances of Amazon Lab126's own "ACE NNA" (`amazon,nna-1.0`, driver `acenna`). It is not MediaTek's APUSYS, MDLA or VPU |
| Is there GPL source? | Yes for power, clocks, bus protection and a thin kernel driver. The driver only passes register accesses and buffers to a closed Amazon library |
| Is it locked? | The driver for the core has no firmware load, signature, secure call or IOMMU step. The policy of the closed firmware (DevAPC, EMI MPU) is not visible in source and is **unknown** |
| Can OpenDot power it? | Probably: the power domains, PLLs and muxes are already in our kernel and match the vendor's values. Never tried |
| Can OpenDot run a model on it? | **No, not today.** The instruction format, the register programming model, the start sequence and the compiler are published nowhere we found |
| Does OpenDot need it? | Not for the wake word, which costs about 0.8 million multiplications a second. Only a much larger model would gain |
| What was added? | This document. No patch, device tree node, driver or crate; [why](#why-there-is-no-scaffold) |

**Verdict: feasible to power and identify on a unit that can be recovered, not feasible to use for inference without a reverse-engineering project of its own. Keep the models on the CPU.**

## Sources

Amazon publishes the GPL sources of the Echo Dot. Four archives were already unpacked on the development host, outside the repository. None of their content is in this repository.

| Archive | SHA-256 |
|---|---|
| `Echo_Dot_5th_Gen_src-6.5.7.1-20251027.tar.bz2` | `3393f3db981e6ce64a4bb034788a0afac37b76eef11519be59683bfaf67e3852` |
| `Echo_Dot_5th_Gen_src-6.5.5.5-20221208.tar.bz2` | `22986807e8c1fe8fdaab9d896947cd5d0a45177347f20831c89ef5261b6cb281` |
| `Echo_Dot_5th_Gen_Clock_src-6.5.7.1-20251027.tar.bz2` | `2b45aaa420ff9852815730dbf8a7ea3cd3154d435a6d95db626d8a43b77d72af` |
| `Echo_Dot_5th_Gen_Clock_src-6.5.5.5-20221207.tar.bz2` | `1ec7cd781bc571bd0c0c0fa18082454ce9c88bcfe83982917f4edd275e8c734f` |

Citations use these prefixes:

- `V:` is `kernel/mediatek/5.4/` in `platform.tar` of the first archive, the vendor's Linux 5.4.
- `E:` is `buildroot/board/cannoli/echo64/patches/mt8519-612/` in this repository.
- `D:` is `buildroot/board/cannoli/echo64/dts/` in this repository.
- `O:` is the same vendor kernel path in the second archive, 6.5.5.5.
- `L:` is Linux 6.12.120 with the echo64 and OpenDot patches.

The three driver files in the vendor kernel are identical in all four archives.

Each statement has one of three grades. **Source** means that the cited line says so. **Inferred** means that it follows from several lines but was not observed. **Unknown** means that only the chip can answer.

## The core

**Source:**

- The driver calls itself "Amazon ACE NN Kernel Driver", author "Amazon Lab126" (`V:drivers/misc/amazon/acenna_kmod.c:57-58`), version 1.6.0 (`V:drivers/misc/amazon/acenna_kmod.h:12`).
- It matches `amazon,nna-1.0` (`acenna_kmod.c:192-196`) and creates `/dev/acenna0` and `/dev/acenna1` (`acenna_kmod.h:13-14`).
- The vendor kernel builds it for this chip and leaves all of APUSYS off (`V:arch/arm/configs/mt8519_defconfig:1874-1875`, `1686-1692`).
- The same driver has branches for Amlogic chips (`acenna_kmod.c:47-48`). A second copy, version 1.6.13 in `vendor/amazon/acenna/kmod/` of the 6.5.5.5 archives, also includes headers for MT8512, MT8696 and MT8169 (`acenna_kmod.c:77-81` there). Those headers are not in the archives.
- That second copy can run a power-on self test, `nna_post(reg_base, &nna_halt)` (`159-163`, `404-406`, `1559-1561` there). Its body is in none of the four archives. Its arguments, a register base and a HALT state, suggest that it runs something and waits for the end. It probably loads a small program, though a test built into the core would fit too. That makes it **the best lead to the missing format**.
- Public copies of Amazon's MT8169 tablet kernel, for example [this one](https://github.com/vendor-mtk-sources/Amazon-Fire_HD8_12th_Gen/tree/00eb73765b806aeede280ba42e0386132d3405ab/src/kernel/mediatek/mt8169/5.4/drivers/misc/amazon), contain the driver without `mt8169_acenna.h` and without the self test. A public [MT8512 kernel](https://github.com/npnet/android_kernel_mt8512_echo4thgen/tree/9eabe01520f023ec0bb1f8fade2e6f8576360900/drivers/misc/amazon) has the Makefile entry but not the driver.
- Public Amlogic device trees describe the same compatible: `mesont7.dtsi:386-483` in [khadas/common_drivers](https://github.com/khadas/common_drivers/blob/3a11a86a02e759fc57fc79410215f7c0c3a0d8e0/arch/arm64/boot/dts/amlogic/mesont7.dtsi) has four enabled nodes, `amazon,nna-1.0` to `-1.3`.

**Inferred:** the core is Amazon's own design, present in chips of at least two makers. It runs a downloaded program: the driver switches it into a "download mode" to clear an instruction memory (`V:drivers/misc/amazon/mt8519_acenna.h:136-154`), and its interrupt means that a program reached HALT (`acenna_kmod.c:979-981`).

**Unknown:** operations per second, number of MAC units, data types, size of the internal memories, core version or ID register. The name "AZ2" does not occur in the vendor's driver or device tree. The link between AZ2 and MT8519 comes from the press and from other projects, so treat it as a label.

## Hardware description

### Addresses and interrupts

| Block | Address | Interrupt | Source |
|---|---|---|---|
| Shared clock and configuration registers, `mediatek,mt8519-nna` | `0x10200000`, 4 KiB | none | `V:arch/arm/boot/dts/mediatek/mt8519.dtsi:806-810` |
| Core 0, domain IP0 | `0x10201000`, 4 KiB | SPI 206, level high | `mt8519.dtsi:812-832` |
| Core 1, domain IP1 | `0x10202000`, 4 KiB | SPI 203, level high | `mt8519.dtsi:834-853` |
| Infrastructure IOMMU 0 and 1 | `0x10240000`, `0x10245000` | SPI 302 and 307 | `mt8519.dtsi:959-977`, both `disabled` |

Both cores are enabled in the vendor's device tree: neither node has a `status`, and no board file overrides them. Neither has `iommus` or `resets`. Only core 0 has a `memory-region`: a reusable CMA pool of 64 MiB (`mt8519.dtsi:293-297`, `817`).

### Registers that the source names

This is the complete list. Anything beyond it would be invented.

| Register | What the source does | Source |
|---|---|---|
| shared `0x0fc` bit 0 | gate of `nna_26m_clk`, parent `ipsys_f26m_cgen` | `V:drivers/clk/mediatek/clk-mt8519-nna.c:27-31`, `48` |
| shared `0x100` bit 0 | gate of `nna_emi_clk`, parent `mem_466m_sel` | `clk-mt8519-nna.c:15-19`, `44` |
| shared `0x108` bit 0 | gate of `nna_axi_clk`, parent `axi_sel` | `clk-mt8519-nna.c:21-25`, `46` |
| shared `0x710` | written with 0, "enable high performance" | `mt8519_acenna.h:108-109` |
| core `0x18` bit 0 | 1 enters the download mode, 0 leaves it | `mt8519_acenna.h:140-152` |
| core `0x44` | read in the interrupt handler and on close; written with 0 twice in the download mode and once after it | `acenna_kmod.c:609`, `1229`; `mt8519_acenna.h:147-153` |

The gates have one register each and no separate set and clear registers. Bit value 1 means that the clock runs (`mtk_clk_gate_ops_no_setclr_inv`, `L:drivers/clk/mediatek/clk-gate.c:148-152`). `0x44` plausibly acknowledges the interrupt on read and starts or resets something on write. That is a guess, not a fact.

### Power

The sequence for IP0 is the generic MediaTek one, run by `scpsys_power_on()` (`L:drivers/pmdomain/mediatek/mtk-pm-domains.c:242-300`). It is the same in the vendor's kernel (`V:drivers/soc/mediatek/mtk-pm-domains.c:200-252`):

1. Enable the three NNA gates. Their names contain no `-`, so they count as basic clocks and come before the power switch (`V:arch/arm/boot/dts/mediatek/mt8519.dtsi:586-604`, `L:drivers/pmdomain/mediatek/mtk-pm-domains.c:439-447`).
2. Set `PWR_ON` and `PWR_ON_2ND` in the control register and wait for both status bits.
3. Clear `PWR_CLK_DIS`, then `PWR_ISO`, and set `PWR_RST_B`. This is the only reset the source has for the core.
4. Clear the SRAM power-down bit and wait for its acknowledge.
5. Release the bus protection in infracfg.

**The core clock is not part of this sequence.** The vendor's driver enables the core's mux in `nna_runtime_resume()` after the domain is on and before the first register access (`acenna_kmod.c:366-374`, `mt8519_acenna.h:87-91`). A domain that reports "on" is therefore not enough to touch the core.

If the status bits never come, `scpsys_power_on()` switches the clocks off again but leaves `PWR_ON` and `PWR_ON_2ND` set (`L:drivers/pmdomain/mediatek/mtk-pm-domains.c:262-269`, `312-316`). Plan for a power cut to clean that up; whether a reset is enough is unknown.

| | IP0 | IP1 |
|---|---|---|
| Domain number | 5 | 6 |
| Control register in SCPSYS (`0x10006000`) | `0xE34` | `0xE38` |
| Status bit in `0xEEC` and `0xEF0` | 9 | 10 |
| SRAM power-down bit, acknowledge bit | 8, 12 | 8, 12 |
| Bus protection, step 1 | bit 18 | bit 24 |
| Bus protection, step 2 | bits 19, 21 | bits 20, 22, 23 |

Vendor: `V:drivers/soc/mediatek/mt8519-pm-domains.h:119-160` and `V:include/linux/soc/mediatek/infracfg.h:37-42`. OpenDot has the same values from echo64: `E:drivers/pmdomain/mediatek/mt8519-pm-domains.h:127-167` and `E:0002-soc-mediatek-infracfg-add-mt8519-bus-prot.patch:38-43`.

**Inferred:** the shared block at `0x10200000` is outside both domains, because its gates are switched before either domain has power.

### Clocks

- Each core has a mux in `CLK_CFG_8` (`0x0c0`) with its own gate, bit 7 for core 0 and bit 15 for core 1; there 1 means **off** (`E:drivers/clk/mediatek/clk-mt8519.c:507-511`).
- Core 0 prefers IPPLL and core 1 NNAPLL (`clk-mt8519.c:359-389`; `mt8519.dtsi:819-828` and the matching lines of core 1). The PLLs are at `clk-mt8519.c:836-839`.
- The driver picks 800, 400, 200, 100 or 26 MHz (`mt8519_acenna.h:49-75`). The numbers are in its comments; the PLL rate on a real unit is **unknown**.
- `mem_466m_sel`, the parent of the EMI gate, is registered in neither kernel (`clk-mt8519.c:33-35`). The gate stays an orphan with rate 0.

OpenDot has the muxes, the PLLs and the binding numbers (`E:include/dt-bindings/clock/mt8519-clk.h:230-235`). Only the driver for the three gates is missing.

### Memory access

- The core is a bus master that gets **physical** addresses. The driver allocates with `dma_alloc_coherent()` and hands the physical address to userspace (`acenna_kmod.c:746-772`). The mask is 32 bits (`127`).
- Names for three IOMMU ports of the NNA exist (`V:include/dt-bindings/memory/mt8519-memory-port.h:11-13`), but the IOMMU nodes are disabled, no driver in the vendor's tree matches `mediatek,mt8519-iommu-infra`, and `CONFIG_MTK_IOMMU` is off (`mt8519_defconfig:4178-4179`).
- **Inferred:** under Fire OS nothing in Linux limits what the core reads or writes. Only the EMI MPU could. In release 6.5.5.5 Linux itself asks the firmware for a region over all of the DRAM without protection, for all 16 domains (`O:arch/arm/boot/dts/mediatek/mt8519.dtsi:906-910`, `O:drivers/memory/mediatek/emi-mpu.c:228-247`, `424`). Release 6.5.7.1 has neither the region nor the call, and OpenDot has none either. So the memory that the core may reach under OpenDot can differ from Fire OS.

## Gates

| Gate | What the source shows | What stays open |
|---|---|---|
| Firmware signature for the NNA | None. `acenna_kmod.c`, `acenna_kmod.h` and `mt8519_acenna.h` contain no firmware request, secure call, signature or TEE use | Whether the closed library or the core itself checks its program |
| Secure calls | The vendor's list of SiP services has numbers for the EMI MPU (`V:include/linux/soc/mediatek/mtk_sip_svc.h:29-39`), DevMPU and DevAPC permissions (`72-84`), M4U and APUSYS, none for the NNA. Release 6.5.5.5 sets an EMI MPU region through them (`O:drivers/memory/mediatek/emi-mpu.c:424`) and has drivers that query permissions, both off for this chip: `DAPC_PERM_GET` (`O:drivers/soc/mediatek/devapc/devapc-mtk-multi-ao.c:527-540`) and `DEVMPU_PERM_GET` (`O:drivers/soc/mediatek/devmpu/devmpu.c:133-142`) | Whether BL31 sets up the core before Linux, and whether it answers the two `PERM_GET` calls, which could tell the policy without touching the core |
| DevAPC, which says who may touch a peripheral | The vendor's Linux reads and clears violations (`V:drivers/soc/mediatek/mtk-devapc.c:72-84`, `125-233`) and switches their reporting on and off (`238-253`). It sets no permission and makes no secure call, so earlier firmware sets the policy. **OpenDot cannot see violations at all**: the mainline driver knows only MT6779 and MT8186 (`L:drivers/soc/mediatek/mtk-devapc.c:244-247`) and our device tree has no DevAPC node | The policy for `0x10200000`–`0x10202fff` |
| EMI MPU, which says who may touch memory | 32 regions and 16 domains (`mt8519.dtsi:898-905`). Release 6.5.5.5 opens all of the DRAM from Linux, see [memory access](#memory-access) | Regions, and the domain of the NNA |
| BL2, BL31, OP-TEE | Closed and stock on our units ([boot chain](mainline-uboot.md)). Nothing published connects them with the NNA | State of IP0 and IP1 at handover |
| Vendor U-Boot | Clock tables only: NNAPLL, IPPLL and both muxes (`drivers/clk/mediatek/clk-mt8519.c:53-56`, `396-425`, `556-561` under `bootable/bootloader/mediatek/u-boot/`). No power-up of IP0 or IP1 and no access to the core | Which rate and parent it leaves behind |

The vendor's driver is ordinary non-secure Linux that switches the power, writes the registers and takes the interrupt. That is good evidence that non-secure access is allowed **under Fire OS**. OpenDot boots with the same BL2, BL31 and OP-TEE, so the same policy for the registers is likely, but Fire OS's own U-Boot is not in our chain and nobody has tried.

A gate that is ours, not Amazon's: a core that masters the bus without an IOMMU can overwrite the kernel. A driver that lets userspace write its registers, as Amazon's does, gives that userspace the whole machine.

## OpenDot today

- The device tree declares the domains 7, 4, 3 and 0, not 5 and 6 (`D:mt8519.dtsi:234-274`), and has no node for the NNA. The kernel never touches the core.
- The kernel has no CMA, no IOMMU support and no modules, in the base configuration merged with `linux.fragment`.
- **`CONFIG_DEVMEM=y` is set by default**, because neither file mentions it. `STRICT_DEVMEM` protects RAM but not the registers of a block without a driver (`L:lib/devmem_is_allowed.c`), and `IO_STRICT_DEVMEM` is off. So root on an OpenDot image can reach the NNA through `/dev/mem`. **Never do that.** Reading a block without power or clock can hang the bus, and then only the watchdog or the power plug helps. Switching `DEVMEM` off in the image is a separate change worth its own review; other tools may use it.

### Declaring the domains is not harmless

Adding nodes for domain 5 and 6 looks passive. It is not:

- The power controller turns every declared domain **on** when it probes, unless the domain has `MTK_SCPD_KEEP_DEFAULT_OFF` (`L:drivers/pmdomain/mediatek/mtk-pm-domains.c:485-500`). IP0 and IP1 do not have it. Unused domains go off again late in the boot, but by then the sequence has run.
- `clk_ignore_unused` in our boot arguments (`CONFIG_CMDLINE`, forced, in `buildroot/board/cannoli/echo64/configs/mt8519-612-base.config:77-78`) keeps unused PLLs and muxes as the firmware left them.
- If one domain fails, for example because the NNA gates have no driver or the status bit never comes, the probe removes **all** domains (`mtk-pm-domains.c:712-744`). USB and the audio DSP use the same controller.
- `status = "disabled"` is honoured for direct children (`712`), but not for nested ones (`546`).

A `disabled` consumer node therefore does not make a patch safe. The domain nodes must be disabled too.

## Why there is no scaffold

A scaffold was possible and was tried outside the repository. It was not committed.

**What the trial showed**, on Linux 6.12.120 with the echo64 and OpenDot patches 0001–0017 and `gcc` 13.3:

- The vendor's `clk-mt8519-nna.c` compiles unchanged for arm64, without warnings at `W=1`.
- The Cannoli device tree with the shared block, both cores and both domains, all `disabled`, compiles with no more warnings than before.

A compile proves that names and types fit. It says nothing about the chip.

**Why it stays out:**

1. It would have no user. Without the program format, a driver can switch the core on and do nothing with it.
2. Every patch is a hashed input of the release kernel. It would change the image that is waiting for its evidence, for no function.
3. The first real test can hang the bus, and [no unit has a recovery path over USB](recovery-limits.md#current-bench-access).
4. A driver skeleton with guessed registers would look like knowledge.

If it is ever added, all of these must hold, and a test must check them:

- a Kconfig symbol with `default n`, absent from the base configuration, `linux.fragment` and every image profile;
- `status = "disabled"` on the shared block, both cores **and both domain nodes**, in every shipped device tree;
- `MTK_SCPD_KEEP_DEFAULT_OFF` on both domains, so that an enabled node still does not switch anything at boot;
- a separate lab device tree that the release build does not pack;
- no register access from userspace, no physical addresses in the interface, no `/dev/mem`.

## Would our models gain?

| Workload | Size | Load | Verdict |
|---|---|---|---|
| Wake word, `okay_nabu` | 60 KB, int8 | 24,096 MACs per run, one run per 30 ms: **0.8 million MAC/s** | CPU |
| Voice activity | [Silero VAD](https://github.com/snakers4/silero-vad/blob/446da2ad95fc90d67a3b12e12ea3f5410b9b3ec4/README.md) as an example: 2 MB | its authors state under 1 ms per 30 ms chunk on one CPU thread, on their machine | CPU |
| Sound events | [YAMNet](https://github.com/tensorflow/models/blob/c14bf9ad91962cf189f9f58db2132c06247fcd53/research/audioset/yamnet/README.md) as an example | 69.2 million multiplications per 0.96 s frame; with the usual half overlap **144 million MAC/s** | CPU first; the only candidate |

The wake word figure was counted from the tensor shapes of the pinned model file ([wake-word.md](wake-word.md#engine-and-models)), read with the interpreter of TensorFlow 2.22: 20,736 in `CONV_2D`, 2,976 in `DEPTHWISE_CONV_2D` and 384 in `FULLY_CONNECTED`. The input holds three feature frames of 10 ms, and the detector runs the model when all three are filled (`wake-word/src/detector.rs:108-120`). The detector runs about 100 times faster than real time even under `qemu-aarch64`. OpenDot has no voice activity or sound event model today; the other two rows are examples.

**CPU baseline, an estimate and not a measurement.** The vendor lists the Cortex-A55 cores at 1.7 GHz (`mt8519.dtsi:47-53`). If the core has the int8 dot product instructions, one 128-bit operation per cycle gives a peak of 27 billion MAC/s per core. At 5 to 10 % of that peak, YAMNet needs 5 to 11 % of one core. Whether the MT8519 has these instructions, its sustained clock and its thermal limit are unknown; measure on the CPU before anyone considers the NNA.

**What would constrain the NNA**, as far as known:

- **Data type and operators:** unknown. The wake word also keeps state between runs (`VAR_HANDLE`, `READ_VARIABLE`, `ASSIGN_VARIABLE`) and uses 13 operator types for 24,096 MACs, a poor fit for any accelerator.
- **Internal memory:** unknown. Its existence is known, its size is not.
- **RAM:** Amazon reserves 64 MiB, one eighth of our 512 MiB (`D:mt8519-amazon-common.dtsi:24-27`). CMA pages remain usable for movable data, but OpenDot has no CMA today.
- **Power:** two PLLs, two domains and a wakeup of the memory bus for a load that the CPU barely notices. For an always-on wake word this probably costs energy instead of saving it.

## Licences and clean-room rules

The project licence is a panel verdict that Jakub confirms at the merge: D1, `MIT OR Apache-2.0` for our own code (`docs/mega-audit-report.md` on `t3-hp/mega-audit-perfection`, `377820a`). D2 is in `docs/opensource-audit.md` on `t3-hp/repo-opensource-polish` (`4da9d26`): GPL-2.0-only code is never compiled into the agent and runs in a separate process. Neither document is on this branch.

| Part | Licence | Rule |
|---|---|---|
| Kernel driver, clock driver, device tree | GPL-2.0-only | May take facts and code from Amazon's and MediaTek's GPL files, with attribution and an entry in [upstream.md](upstream.md). `acenna_kmod.c` says `GPL-2.0` in its SPDX line and `Dual BSD/GPL` in `MODULE_LICENSE` (`1`, `59`); use the stricter one |
| Header shared with userspace | `GPL-2.0-only WITH Linux-syscall-note OR MIT` | Written by us, not derived from `acenna_kmod.h` |
| Compiler, runtime, Rust crate | `MIT OR Apache-2.0` | Contains no GPL code. Talks to the kernel through the device file only |
| Amazon's library, compiled models, Fire OS images | proprietary | Never in the repository, never needed at build or run time |

The kernel boundary satisfies D2 by itself: a system call is not linking.

If someone reverse-engineers the program format, two people or two isolated agents are needed. One observes and writes a specification in their own words; the other writes code from that specification alone. Whether taking apart Amazon's library is allowed for interoperability depends on the country and the licence terms. That is a question for Jakub and possibly a lawyer, before the work starts.

## Recommended open stack

1. **Now: the CPU.** `wake-word/` already runs int8 models in safe Rust. A larger model needs a few more operators and perhaps NEON kernels, all testable without an Echo.
2. **Kernel, if the format becomes known:** a driver in `drivers/accel` (DRM), not a character device like Amazon's. Buffers are GEM objects, jobs go through the DRM scheduler, and the kernel builds every address itself. The `rocket` driver for Rockchip's NPU in Linux 6.18 is the closest model. Linux 6.12 has the subsystem but not `rocket`, so that means a backport or a newer kernel.
3. **Isolation first:** either a driver for the infrastructure IOMMU, or a kernel check of every program. The second needs the complete instruction format.
4. **Userspace:** a compiler from a quantized TFLite model to core programs, and a small Rust runtime in its own process. The DRM subsystem [accepts a new interface only with an open userspace](https://docs.kernel.org/gpu/drm-uapi.html#open-source-userspace-requirements), so the two have to arrive together.

Do not port `acenna_kmod.c`. Besides its design, it has defects that a port would inherit. They come from reading the source and were not tested:

- `REG_READ` and `REG_WRITE` accept an offset one word past the end (`acenna_kmod.c:704-705` uses `>` where `>=` is needed);
- the `SYNC` calls use `clientid` and `memid` from userspace as array indices without a check (`674-681`), and `offset + size` is signed (`687`);
- several failures in `probe` return 0, so a device without registers or interrupt counts as bound (`1296-1307`, `1325-1328`);
- the domain is switched on in `probe` and nothing there releases it (`1400-1401`), so the core keeps its power while idle.

## Bring-up checklist

Nothing below is approved. Each stage needs the one before it, Jakub's approval in the thread that runs it, the Echo lock, and a review by `reviewer`, or `risk-reviewer` where `CLAUDE.md` says so.

**Stage 0, no hardware**

- [ ] Look for the body of `nna_post` in Amazon's own source archives for devices with MT8512, MT8696 and MT8169. Only third-party copies were checked, by file name and code search. If it exists under the GPL, it could give a start sequence and one sample program. That would help, but it is neither an instruction set nor a compiler.
- [ ] Ask whether anyone has published the format. The web searches of 22 December 2026 found nothing; that is not proof.
- [ ] Decide the legal question above.
- [ ] Measure the CPU cost of a real sound event model. If one core suffices, stop here.

**Stage 1, preconditions on hardware**

- [ ] A unit that Jakub has written may be lost, or one with a proven recovery path. None exists now.
- [ ] A tested automatic way back from a hung bus: a hardware watchdog that is running before the first access, a trial boot of the lab image, and a fall back to the committed slot. The test must include one CPU that hangs in a bus access while another still runs, because the second one could keep feeding the watchdog.
- [ ] A way to see DevAPC violations, reviewed on its own. Without it, a blocked access may look like a register that reads zero.
- [ ] A lab kernel for one boot at a time. No stage may leave anything in the committed slot.
- [ ] Jakub is at the unit for every hardware stage, able to cut the power.
- Way back: the watchdog test hangs a CPU on purpose, so a power cut is part of the plan.
- [ ] Alternatively, a development board with an Amlogic T7 that can be reflashed. Whether its core is present, usable and close enough to ours is unknown.

**Stage 2, look without touching the block**

- [ ] Leave the driver for the NNA gates out of the kernels of stages 2 and 3. Even reading `clk_summary` asks every registered gate for its state (`L:drivers/clk/clk.c:3320-3321`) and would touch the shared block.
- [ ] Read the status registers `0xEEC` and `0xEF0` of SCPSYS through a small built-in diagnostic, not `/dev/mem`. SCPSYS is always on and the kernel uses it already. Record bits 9 and 10 at boot.
- [ ] If either bit is set, stop and plan again. With `KEEP_DEFAULT_OFF` the kernel would only warn and treat the running domain as off (`L:drivers/pmdomain/mediatek/mtk-pm-domains.c:491-494`, `524-525`).
- [ ] Record the rates of IPPLL and NNAPLL and the parents of both muxes from the clock framework.
- [ ] Optional, with a review of its own: ask BL31 for the DevAPC permission with `DAPC_PERM_GET`. It is a call into closed firmware with unknown support on this chip, so an error or a zero proves nothing.
- Way back: nothing was written; reboot into the committed slot.

**Stage 3, first access: the shared block**

- [ ] Read the gate register `0x102000fc` once, with nothing else changed. This is the first access to a range with an unknown DevAPC policy, so it comes before any write. That the block answers while both domains are off is inferred, not known. The gates live there, so even "power only" would write to it.
- [ ] A bus fault, a hang or a DevAPC violation ends the project on this boot chain. A plain zero without a DevAPC reader proves nothing: stop as well.
- Way back: the watchdog resets a hung unit and the committed slot starts. If the watchdog does not fire, cut the power.

**Stage 4, power without touching the core**

- [ ] Lab device tree, `KEEP_DEFAULT_OFF`, one domain, slowest core clock (26 MHz).
- [ ] Switch on, read the status in SCPSYS, switch off. Once first, then 100 times. No access to `0x10201000`.
- [ ] Watch USB, audio, temperature and DevAPC violations. Stop at the first timeout and do not try again in the same boot, because the domain stays half on.
- Way back: cut the power, wait and boot the committed slot. A warm reset is not enough until someone has shown that it clears `0xE34` and `0xE38`.

**Stage 5, first access: the core**

- [ ] Confirm four things in this order: the domain is on, the three gates are on, the bus protection is released, and the core's mux is enabled with a running parent (bit 7 or 15 of `CLK_CFG_8` is 0). Then read core `0x18` once. The stop rules of stage 3 apply.
- [ ] Do not read or write `0x44` before its meaning is known, and never write an address register: the core could then write anywhere in memory.
- [ ] Afterwards switch the mux off, then the domain, and check the status bit.
- Way back: as in stage 4.

**Stage 6, programs.** Only with a specification, isolation and a new plan.

## Open questions

- Does the firmware allow access from Linux under OpenDot's boot chain?
- In what state do BL2, BL31 and U-Boot leave IP0, IP1, the two PLLs and the muxes?
- Does BL31 on this chip answer `DAPC_PERM_GET` or `DEVMPU_PERM_GET`? Which slave index is the NNA?
- Which memory may the core reach when Linux does not open an EMI MPU region?
- Does a warm watchdog reset switch a half-powered domain off?
- Is the body of `nna_post` published anywhere, and does it contain a program?
- What do `0x18`, `0x44` and `0x710` really do, and which other registers exist?
- What are the program format, the operators, the data types and the internal memory?
- Do the IOMMU ports work, and can the IOMMU be enabled from Linux?
- Are both cores working on every unit?
- Which rate and temperature can the cores sustain in this case?

## Repeating the checks

Set `VENDOR` to the unpacked vendor kernel and `TREE` to a disposable Linux 6.12.120 with the echo64 and OpenDot patches. The first command must print nothing.

```sh
grep -niE 'request_firmware|smc|signature|verify|iommu|secure|tee' \
  "$VENDOR"/drivers/misc/amazon/acenna_kmod.[ch] "$VENDOR"/drivers/misc/amazon/mt8519_acenna.h
cp "$VENDOR/drivers/clk/mediatek/clk-mt8519-nna.c" "$TREE/drivers/clk/mediatek/"
echo 'obj-$(CONFIG_COMMON_CLK_MT8519) += clk-mt8519-nna.o' >> "$TREE/drivers/clk/mediatek/Makefile"
cp buildroot/board/cannoli/echo64/configs/mt8519-612-base.config "$TREE/.config"
make -C "$TREE" ARCH=arm64 CROSS_COMPILE=aarch64-linux-gnu- olddefconfig modules_prepare
make -C "$TREE" ARCH=arm64 CROSS_COMPILE=aarch64-linux-gnu- W=1 drivers/clk/mediatek/
```
