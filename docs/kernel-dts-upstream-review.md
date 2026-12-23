# Upstream review of the kernel patches and device tree

State on 22 December 2026, for Linux 6.12.120. It covers the baseline `d6509d4` with the changes of this branch, and, read-only, the branches `ota-nand-write` (`6fe081e`), `speaker-output` (`1212ca8`, and `653141b` for its device tree line), `mt8519-hifi4-adsp` (`396f14d`), `accelerometer` (`17e0df2`) and `room-temperature` (`381b5ca`). "Mainline" is Linus' tree at `c912c0c963de`.

Nothing here has been sent anywhere, and nothing here was tried on an Echo. Sending needs Jakub.

- [Result](#result)
- [Patch numbers](#patch-numbers)
- [Merging the branches](#merging-the-branches)
- [Categories](#categories): [OpenDot patches](#opendot-patches), [echo64 patches](#echo64-patches), [echo64 drivers](#echo64-drivers), [device tree](#device-tree)
- [AUXADC and the thermal controller](#auxadc-and-the-thermal-controller)
- [ADSP_TOP and audio capture](#adsp_top-and-audio-capture)
- [Checks](#checks)
- [Binding schema coverage](#binding-schema-coverage)
- [Licences and sign-off](#licences-and-sign-off)
- [Maintainers and lists](#maintainers-and-lists)
- [Rows for `docs/upstream.md`](#rows-for-docsupstreammd)

## Result

- Mainline has no MT8519 support: a search for `mt8519` finds nothing. Everything that names the SoC therefore waits for clock, pin control, power domain and a minimal device tree, in that order. Only fixes to existing mainline drivers can go earlier.
- Two patches fit mainline without a code change: `0023` (AUXADC set and clear registers) and `0024` (AUXADC raw and scale). `0022` (MAX98396 data monitor) fixes a bug that is still in mainline and needs only to be regenerated without `0006` below it.
- The AUXADC race is real in 6.12.120 and in mainline, by reading the code. `0023` closes it for every IIO channel except 11, the thermal controller's own. A read of channel 11 through sysfs still disturbs the controller.
- The `ADSP_TOP` description could power the DSP block off at boot, or take down the whole power controller. `0026` prevents both as long as no driver uses the domain and the power controller probes without an error. Before the DSP driver is ever enabled, the audio front end has to hold the domain itself, or a measurement has to show that it does not need it.
- `dtc` warnings of the baseline: 12 per image DTB before, 0 with the flags mainline uses.

## Patch numbers

Two branches use or proposed `0018`, and the accelerometer and room temperature branches start again at `0001` in their own directories. This is the one order for `buildroot/patches/linux/`. The whole series, with all branches together, applies in it with Buildroot's `-F0` on top of the echo64 series.

| Number | File | From | Was |
|---|---|---|---|
| 0001–0017 | the baseline | `d6509d4` | the same |
| 0018 | `0018-mtd-ubi-opendot-slot-write-guard.patch` | `ota-nand-write` | the same |
| 0019 | `0019-mtd-ubi-opendot-uboot-slot-update.patch` | `uboot-wifi-ota` | the same |
| 0020 | `0020-asoc-max98396-add-speaker-fault-interface.patch` | `speaker-output` | the same |
| 0021 | `0021-asoc-mt8519-speaker-off-at-stream-end.patch` | `speaker-output` | the same |
| 0022 | `0022-asoc-max98396-fix-data-monitor-threshold.patch` | `speaker-output` | the same |
| 0023 | `0023-iio-mt6577-auxadc-use-set-clear-registers.patch` | this branch | new, the proposed second `0018` |
| 0024 | `0024-iio-adc-mt6577_auxadc-expose-raw-and-scale.patch` | `room-temperature` | `room-temp/0001` |
| 0025 | `0025-misc-cannoli-board-probe-detect-the-accelerometer.patch` | `accelerometer` | `accelerometer/0001` |
| 0026 | `0026-pmdomain-mt8519-keep-adsp-top-default-off.patch` | this branch | new, first proposed as `0019` |
| 0027–0029 | free | | |
| 0030 | `0030-adsp-mediatek-add-mt8519-hifi4.patch` | `mt8519-hifi4-adsp` | the same |
| 0031 | `0031-dt-bindings-mt8519-adsp.patch` | `mt8519-hifi4-adsp` | the same |
| 0032 | `0032-remoteproc-mt8519-adsp-diagnostics.patch` | `mt8519-hifi4-adsp` | the same |
| 0033 | `0033-dt-bindings-mt8519-adsp-mailbox.patch` | `mt8519-hifi4-adsp` | the same |

- `0024` must follow `0023`. It applies with line offsets only.
- Numbers stay reserved when a branch is dropped. New work starts at `0027`, then `0034`.
- `accelerometer/0002` and `room-temp/0002` change files of this repository, not the kernel tree. They get no number: whoever integrates the branch applies them to the DTS and drops the files.
- A file in `buildroot/patches/linux/` is applied to every image. A patch that should stay out of the image stays in its own directory until then.

## Merging the branches

`ota-nand-write` and the later pre-sealing work are merged into this tree, and `tools/test-check-chosen.sh` has the values of the last row. The only text conflict was with `ota-nand-write`, in `tools/test-check-chosen.sh`, because both change the hash of the compiled DTB. Take these values, computed from the merged sources:

| Merge | `BUILD_DTB_SHA256` (`-ro`) | `BUILD_RAM_DTB_SHA256` (`-ram`) |
|---|---|---|
| this branch alone | `186221c5efcd8dde6411362f845a74ca51334217bd0ed6e40d4bd66b10c768c0` | no such file |
| with `ota-nand-write` | `ff1a61c521f58178ac3db5466fe00c9d6dd7d9b821c99d009f53697d6f4b94b5` | `186221c5efcd8dde6411362f845a74ca51334217bd0ed6e40d4bd66b10c768c0` |
| with `ota-nand-write` and the DTS of `integrated-v1-candidate` | `bceaa6a0ca13c06b2c5106ebfc50dbda139c63f41a6ac7d9a2461c395ef135dc` | `839225848c06c6525a0b6f6b3c170fd2870a6469a363aba00057056d9aa16e5a` |

- `accelerometer/0002` has the line `fixedregulator@6 { };` as context. It is now `regulator-led-power { };`. With that line changed it applies.
- `room-temp/0002` applies as it is.
- `mt8519-amazon-cannoli-ram.dts` needs a first line `// SPDX-License-Identifier: GPL-2.0-only`. A comment does not change the hash.

## Categories

- **A**: the code fits mainline as it is. What is missing is the submission: an author, a sign-off, a `Fixes:` tag where one is due, and a hardware test where noted.
- **B**: useful upstream after the listed work.
- **C**: stays with OpenDot.

Every patch of ours also needs a full `From:` and a sign-off by a person before it is sent. That is not repeated in the tables. "SoC base" means that mainline must have MT8519 clock, pin control, power domain and device tree first.

### OpenDot patches

| Patch | Category | Reason or work |
|---|---|---|
| 0001 bootstate | C | Exposes an OpenDot register convention |
| 0002 control limits | C | Speaker policy in the device tree, `opendot,*` properties |
| 0003 mute diagnostic, 0004 IRQ failures, 0005 failed reads, 0017 IRQ windows | C | Diagnostics, off in the image, for a driver that is not in mainline. The finding behind them, that a failed I²C transfer drops the interrupt for good, belongs in the driver before that is submitted |
| 0006 MAX98396 errors | B | Applies to mainline with offsets. Split into error returns, the stale register cache, and the unwinding in resume; use `!max98396->vbat` |
| 0007 MAX98396 transitions | B | Mainline has no permanent fault latch that ends only with a reboot. Keep the checked enable and disable, drop the latch or report through `snd_soc_dapm` errors; comment the mutex |
| 0008 speaker profile, 0011 locked switches | C | OpenDot speaker policy in the machine driver |
| 0009 MAX98396 shutdown, 0010 card removal | B | Muting on shutdown and removal is useful to others. Separate it from the latch of 0007 |
| 0012 Cannoli monitor | C | Polls for one board |
| 0013 LED intensities | B | Mainline has changed: it parses unsigned values and clamps them to `multi_max_intensity`, so the bug that matters here is gone. What remains is the strict parsing, to be rewritten on the new code without `-ERANGE`; whether that is worth sending is open |
| 0014 LED transfer errors | B | Split. The IS31FL3246 clamp belongs in that driver before it is submitted. Synchronous errors for one board and the attribute that announces them are C |
| 0015 TSL2540 settings | B | Fold into the driver submission (echo64 `0013`) |
| 0016 six temperatures | C | Diagnostic file. Upstream each sensor would be a thermal zone sensor of its own |
| 0018 UBI write guard | C | The policy of the OpenDot slots |
| 0026 `ADSP_TOP` | B | Fold into the power domain submission (echo64 `0003`); SoC base |
| 0020 speaker fault interface | C | OpenDot sysfs ABI |
| 0021 `ignore_pmdown_time` | B | Fold into the machine driver submission; SoC base |
| 0022 data monitor | B | Regenerate against mainline without 0006, where the calls have no `ret`; two patches, one for the mask and one for 22 → 11 bits, each with `Fixes: 33b7504ae08a ("ASoC: max98396: Make data monitor features configurable")`. The binding already says `[9, 11, 13, 15]`, so the second makes the driver follow it |
| 0023 AUXADC set and clear | A | Applies to mainline with offsets. Test on hardware first, also on one of the other SoCs with the MT8173 data (see [below](#auxadc-and-the-thermal-controller)); `Fixes:` the commit that added the driver, `ace4cdfe67be ("iio: adc: mt2701: Add Mediatek auxadc driver for mt2701.")` |
| 0024 AUXADC raw and scale | A | Applies to mainline, alone or after 0023. New ABI for the driver, so expect a question about keeping `PROCESSED`; the commit message answers it |
| 0025 accelerometer detection | C | Extends the Cannoli board probe |
| 0030 ADSP remoteproc | B | Never run on hardware, which rules out a submission. Then: `ADSP_TOP` held by the audio front end, or the measurement that shows it is not needed ([below](#adsp_top-and-audio-capture)); the partial guard alone is not enough; a comment on the lock, a `MAINTAINERS` entry; SoC base |
| 0031 ADSP binding | B | `maintainers:` holds the placeholder `opendot@example.invalid` and needs a real person. Goes before 0030 |
| 0032 ADSP self test | C | A bring-up tool in debugfs |
| 0033 ADSP mailbox binding | B | Text is ready. Goes with the first user of the compatible; the same register layout is taken from the vendor driver, not tested |

### echo64 patches

Their authors are the echo64 contributors, so a submission needs them or their agreement. All are kept unchanged.

| Patch | Category | Reason or work |
|---|---|---|
| 0001 mtu3 `mediatek,force-vbus` | B | New property needs a binding and a reason why the existing role and VBUS properties do not do |
| 0002 infracfg bus protection | B | Goes with 0003 |
| 0003 power domains | B | Binding, `sram_ctl_offs` explained, 0026 folded in; first in line with the clocks |
| 0004 I²C | B | Binding; `mediatek,enable-multi-user` needs a schema and a reason, or goes |
| 0005 MMC | B | Binding; compare the feature flags with the vendor table, which was not done here |
| 0006 arm64 BL31 call | C | A firmware call and a fixed scratch address in `head.S`. Mainline expects the boot loader to enter the kernel in the right state |
| 0007 SNFI, 0011 sub-page writes | B | Binding for the first; for the second, data from the chip and a review by the MTD side |
| 0008 MT7615 patch semaphore | B | Shorter commit message, the failure it repairs |
| 0009 MT7663 chain mask | B | Applies to all MT7663 devices, so a test on another one |
| 0010 thermal | B | Binding; the eFuse read through OP-TEE needs an `nvmem` provider |
| 0012 btmtksdio retry | B | Shorter commit message, the failure it repairs |
| 0013 TSL2540 driver | B | Binding, 0015 folded in, `MAINTAINERS` entry |
| 0014 board probe wiring | C | See the driver below |
| 0015 pwrseq simple | B | Changes the timing of all users of the property; a better way is a delay of its own |
| 0016 Kconfig and Makefiles | B | Split over the drivers it wires, with help texts |
| 0017, 0018 TLV320ADCx140 | B | Binding for the ADC5120 mode and slot masks, one change per patch |
| 0019 PWM | B | Binding; SoC base |
| 0020 TAS5805M | B | Split: optional reset, optional supply, mono mode. The first two are close to ready; binding for each. Kernel integer types |
| 0021 MT7663 gen4m firmware and CSI | C | Loads a downstream firmware interface and adds `/dev/mt76_csi`. The two sparse findings are in it |

### echo64 drivers

| Files | Category | Reason or work |
|---|---|---|
| `clk-mt8519*.c`, `mt8519-clk.h`, `pinctrl-mt8519.c`, `pinctrl-mtk-mt8519.h`, `mt8519-pm-domains.h`, `mt8519-power.h` | B | The first series. Bindings, checkpatch CHECK items, the headers under the names of the bindings |
| `mt6395-regulator.c` | B | Binding, `MAINTAINERS` entry |
| `gpio-amzncpld.c`, `amzncpld-gpio.h` | B | Binding, vendor prefix `amzn` or `amazon`, the lost interrupt fixed |
| `ak5704.c`, `ak5704.h` | B | Binding, vendor prefix `akm`, 7 checkpatch errors |
| `es7243l.c`, `es7243l.h`, `leds-aw210xx.c` | B | The C files name no author or copyright. Clear up where they come from before anything else. Cannoli does not use them |
| `leds-is31fl3246.c` | B | YAML binding, the clamp of 0014 |
| `mt8519-afe-pcm.c` and the other AFE files | B | Binding; move the hard-coded `ioremap(0x1068f000)` into the device tree; fix the `__iomem` cast at line 3938; restore these registers on resume |
| `mendocino.c` | B | Binding; the audio graph card may replace it |
| `cannoli-board-probe.c` | C | Enables nodes by probing. Mainline accepts this only through its I²C component prober (`i2c_of_probe_component()`); a submission would be a new, small user of that |

### Device tree

| Change | Category | Reason or work |
|---|---|---|
| This branch: `t-phy@11e00000` with `ranges` and children `usb-phy@0`, `usb-phy@10000` | B | Part of the SoC submission, already in the form of the binding |
| This branch: regulators and keys named `regulator-*`, `button-*`, `switch-mute` | B | Part of the board submission |
| This branch: SPDX line in `-ro.dts` | C | The file stays with OpenDot |
| `mt8519.dtsi` | B | `#include` and the macros of the clock and power headers in place of plain numbers; power domains named `power-domain@N`; the binding gaps below |
| `mt8519-amazon-common.dtsi`, `mt8519-amazon-cannoli.dts` | B | Without `cannoli-board`, `issi,led-module`, `rgb-map` and `echo64,install-mode`; a vendor prefix for each custom property |
| `mt8519-amazon-cannoli-ro.dts` | C | Read-only flash, speaker limits, boot state |
| `ota-nand-write`: `-ram.dts`, writable `ubi0` in `-ro.dts` | C | Slot policy; SPDX line missing |
| `speaker-output`: `adi,dmon-*` on `&max98396` | B | Documented properties with valid values. Needs 0022, otherwise the magnitude is not set and the stuck threshold becomes 15 bits; goes with the board |
| `speaker-output` `653141b`: `opendot,playback-enabled` | C | OpenDot policy. Not taken here, waits for Jakub's decision |
| `mt8519-hifi4-adsp`: `mt8519-adsp-experimental.dtsi` | B | Validates against 0031 and 0033. In no image, and must not go into one before the audio front end holds `ADSP_TOP` or the measurement [below](#adsp_top-and-audio-capture) shows that it need not; the partial guard alone is not enough. Then a run on hardware |
| `accelerometer/0002`: `i2c2`, two sensors at `0x19` | B | Both sensors are documented. Upstream only one node can stay, or the hardware prober chooses; the `accel-*` handles in `cannoli-board` are C |
| `room-temp/0002`: multiplexer and five thermistors | B | All compatibles are documented and validate. Pin macros in place of numbers; goes with the board |

The power domain nodes `adsp_ao@4`, `adsp_infra@3` and `audio@0` keep their names on this branch, because the ADSP include extends them by path.

## AUXADC and the thermal controller

**The race is real in 6.12.120 and in mainline.** It was found by reading; no wrong temperature has been seen.

- `mt6577_auxadc_read()` in `drivers/iio/adc/mt6577_auxadc.c` requests a channel with `mt6577_auxadc_mod_reg()`: it reads `AUXADC_CON1` (`0x04`), changes its bit and writes the whole register back, twice per sample. Its mutex covers this driver only.
- `drivers/thermal/mediatek/auxadc_thermal.c` gives the thermal controller the physical addresses of `AUXADC_CON1_SET` (`0x08`) and `AUXADC_CON1_CLR` (`0x0c`), through `TEMP_ADCENADDR` and `TEMP_ADCMUXADDR`. The controller then writes the bit of channel 11 there by itself, about every 20 ms, without the CPU.
- If that write falls between the read and the write of the IIO driver, the old value undoes it. Either the request of the controller is lost, or it comes back right after the controller cleared it to change the sensor. In the second case the sample may come from a multiplexer that has not settled.

A lock shared by the two drivers cannot repair this, because one party is hardware. The registers for it exist: a write to the set or clear register changes only the named bits. `0023` uses them for the match data shared by MT2701, MT2712, MT7622 and MT8173, which `mediatek,mt8519-auxadc` falls back to. MT6765 and MT8186 keep the old sequence, since nothing in the tree shows these registers there.

**What a bad sample could do.** With the MT8519 constants (`MT8519_CALIBRATION` 142) and the default calibration, one step is 136.25 m°C. Raw 3610 is 20 °C, 2986 is 105.0 °C, 2656 is 150.0 °C. Only samples from 2656 to 2986 give a valid temperature of 105 °C or more; the driver rejects those below. One such reading passes the critical trip and powers the Echo off. Whether the hardware ever produces such a sample is not known.

**Exposure.** The baseline has no in-kernel user of the IIO channels, so only a read through sysfs can start the race. `room-temperature` reads them regularly and must not go into an image without `0023`. Mainline boards with the MT8183 (`mt8183-kukui.dtsi`, `mt8183-evb.dts`, `mt8183-pumpkin.dts`) have thermistors on the same block.

**Limits.** The compiled code writes the bit straight to `0x0c` and `0x08` and no longer reads `CON1` on this path (checked in the disassembly). MT8183, MT8188, MT8195 and MT8516 fall back to the MT8173 data too, so they also change to the new path. `auxadc_thermal.c` uses the two registers on MT8183, but it does not support the other three, so the tree does not prove the registers for them. Someone has to test there before the patch is sent.

**Channel 11 stays open.** The IIO driver offers channels 0 to 15 in sysfs. A read of channel 11 clears and sets the bit that the thermal controller uses and shares its data register, with or without `0023`. It can cause the same bad sample. Nothing in OpenDot reads it. Hiding the channel would change the interface of the mainline driver, so that is a question for the maintainers.

Test on an Echo, under the lock: read every channel **except 11** in a loop for an hour next to the six temperatures of `0016`; no invalid value and no jump may appear. Channel 11 must stay out of the loop, because reading it could itself cause a false 105 °C and power the Echo off.

## ADSP_TOP and audio capture

**What the code shows.** `mt8519-pm-domains.h` describes `ADSP_TOP` (domain 2, `SPM + 0xE28`, status bit 16). The generic driver powers on every described domain at probe, and genpd turns the unused ones off late in boot. If one domain fails to power on, the whole controller fails, and audio and USB with it. The audio front end writes four registers of the ADSP bus block through a hard-coded `ioremap(0x1068f000)` at probe: `+0x190`, `+0x120`, `+0x110` and `+0xa00`. It does not restore them on resume. The bus protection bits of `ADSP_TOP` do not overlap those of the audio domain.

**What it does not show** is which domain feeds `0x1068f000`. If that is `ADSP_TOP`, switching it off cuts the path of the capture DMA.

| Way it could go off | State |
|---|---|
| genpd at late init, once the DT describes the domain | closed by `0026`: `MTK_SCPD_KEEP_DEFAULT_OFF`, the domain keeps what the firmware set until a driver for one of its devices probes |
| a failed power-on of `ADSP_TOP` that takes down the controller | closed by `0026`, there is no power-on when the controller probes |
| another domain fails or defers while the controller probes: `scpsys_domain_cleanup()` calls `scpsys_power_off()` for every domain that is physically on, also for one the firmware left on, and `0026` keeps it off on the next try | **open**, in the generic driver; needs a fix there or a second consumer |
| the DSP driver probes and does nothing else: the platform bus powers the domain on before `adsp_probe()`, and `genpd_dev_pm_sync()` queues a power-off right after it | **open**, closed by the guard below |
| `adsp_probe()` fails or returns `-EPROBE_DEFER`: the bus detaches the device, and `genpd_dev_pm_detach()` queues a power-off | **open**, the guard does not help, because it ends with the detach |
| the DSP driver releases the domain when it stops or fails to start (`pm_runtime_put_sync`) | **open**, closed by the guard below |

With `0026`, the message `A default off power domain has been ON` at boot means that the firmware left the domain on. The same flag is used for the DSP domain of the MT8188 in mainline.

`GENPD_FLAG_ALWAYS_ON` is not the answer: it still powers the domain on at probe, and a failure there still takes the controller down. A device link from the audio front end to the DSP would order them but not hold a domain that the audio device is not part of.

**A partial guard for `0030`**, in `adsp_probe()` after `devm_pm_runtime_enable()`, with `#include <linux/pm_domain.h>`:

```c
	ret = dev_pm_genpd_rpm_always_on(dev, true);
	if (ret)
		return dev_err_probe(dev, ret, "cannot keep the power domain on\n");
```

From this point in the probe the domain stays on, also when the DSP stops. The snippet compiles on top of `0030`–`0033` with the `W=1` flags and without a warning; it has not run. It holds only while the driver is bound. A probe that fails, before or after the call, an unbind or a system suspend can still switch the domain off. `suppress_bind_attrs` closes only the unbind; the OpenDot kernel is built without `CONFIG_SUSPEND`. `sdhci-of-dwcmshc.c` uses the same call in mainline.

**The complete guard, and the form for upstream,** is the audio front end as a second consumer of `ADSP_TOP`. Whether it is needed depends on one read on a working unit, under the Echo lock: bit 16 of `SPM + 0xEEC` while capture runs. If it is set, and only then, the audio front end may depend on the domain. In that case it gets `ADSP_TOP` as a second power domain (`dev_pm_domain_attach_list()`) and writes the four registers again on each runtime resume, and genpd itself keeps the domain on during capture, whatever the DSP driver does. A cleanup after a failed probe of the power controller comes before any consumer, so there the front end powers the domain on again when it probes. If it is clear while capture works, the block is elsewhere and the guard is not needed.

Two details matter for that change:

- The domains have to be attached before the `pm_runtime_get_sync()` in the probe of the front end, and its return value has to be checked. Today it is ignored, so a failed power-on of `ADSP_TOP` would go unnoticed. The front end keeps this reference while it is bound, so it holds the domain all that time.
- The register block at `0x1068f000` needs one owner. `0030` claims it as the `bus` region of the DSP node with `devm_platform_ioremap_resource_byname()`. If the front end claims it the same way, the driver that probes second gets `-EBUSY`, and either audio or the DSP is missing. A `syscon` node that both use avoids that. A second `reg` entry of the front end is not free either, it is the audio SRAM.

## Checks

Kernel tree from the tarball in `linux.hash`, all canonical patches applied, gcc 14.2, sparse 0.6.4, dtschema 2026.12.

| Check | Result |
|---|---|
| All patches in order, `-F0` | apply; `0024` with offsets |
| `make W=1`, 51 objects for every C file touched by a driver or patch, all branch options on | 0 warnings, 0 errors; the same for the baseline |
| Each new commit alone, `W=1` (`0026` and `0023` as one) | builds, 0 warnings |
| `make C=1`, the same 51 objects | 3 sites, all in echo64: `mt8519-afe-pcm.c:3938`, `mt7615/csi.c:184` and `:188`; none in `0001`–`0033` |
| `checkpatch.pl --strict --no-signoff`, OpenDot patches | 0 errors; warnings and checks below |
| `dtc`, `-ro.dts` and `cannoli.dts` | 12 warnings each before, 1 after; 0 with the flags of mainline `W=1` |
| `dt-validate` against all schemas | 87 messages before, 82 after, none new |
| `dt-doc-validate` and `yamllint` for `0031`, `0033` | clean, the examples validate |
| `tools/test-dts-warnings.sh`, `tools/test-check-chosen.sh`, `tools/test-linux-inputs.sh`, `tools/test-audio.sh` | pass; 46 of 46 in `test-check-chosen.sh`, where the image step is skipped without a build |

Not run: a full Buildroot image, `make dtbs_check` as a make target (the DTBs were compiled with `dtc` and given to `dt-validate`), the QEMU guests, `tools/micprobe/uml/run.sh`, `tools/test-load-slot.sh`, and anything on hardware. `dt-validate` may skip parts of disabled nodes.

### dtc

The earlier count of 13 included a continuation line. The 12 warnings were 10 `unit_address_vs_reg` (regulators, keys), 1 `simple_bus_reg` (the USB PHY) and 1 `unique_unit_address`. The compiled DTB differs only in node names and in the addressing of the PHY children, which resolve to the same physical addresses. No label, property, `compatible` or DTB name changed.

**Unavoidable:** plain `dtc` still reports `is31fl3246@31` and `lp5036@31`. They are the two LED drivers Amazon fitted, at the same real address; both nodes are disabled and the board probe enables the one it finds. The kernel build turns this check off and uses `unique_unit_address_if_enabled`, which passes. With the accelerometer branch the pair at `0x19` adds a second one.

`tools/test-dts-warnings.sh` compiles every image DTS with the kernel's flags and fails on any output. CI runs it.

### checkpatch

Errors, warnings and checks per file. Clean (0/0/0): 0002, 0004, 0005, 0008–0013, 0015, 0016, 0020–0026, 0032, 0033.

| Patch | E/W/C | What |
|---|---|---|
| 0001 | 0/3/0 | new file without `MAINTAINERS`; `opendot,bootstate` undocumented (twice). Stays, C |
| 0003, 0007 | 0/0/1 | mutex without a comment. The rule against comments in patches wins here; add one on submission |
| 0006 | 0/0/1 | comparison to `NULL`, from the original line |
| 0014 | 0/0/1 | blank line |
| 0017 | 0/1/0 | split string |
| 0018 | 0/1/1 | new file without `MAINTAINERS`; blank line |
| 0030 | 0/1/1 | the same and a lock without a comment |
| 0031 | 0/1/0 | new file without `MAINTAINERS` |

This branch gave `0001` and `0002` a description, wrapped the text of `0003` and corrected a word in `0004`. No code line of `0001`–`0017` changed, because other branches test exactly that code.

| echo64 patch | E/W/C | echo64 patch | E/W/C | echo64 patch | E/W/C |
|---|---|---|---|---|---|
| 0001 | 1/1/0 | 0008 | 1/0/0 | 0015 | 0/0/0 |
| 0002 | 1/0/0 | 0009 | 1/0/0 | 0016 | 0/9/0 |
| 0003 | 1/1/0 | 0010 | 0/2/2 | 0017 | 0/1/0 |
| 0004 | 1/1/0 | 0011 | 0/1/0 | 0018 | 0/2/0 |
| 0005 | 1/1/0 | 0012 | 0/1/0 | 0019 | 0/1/0 |
| 0006 | 1/2/0 | 0013 | 0/2/0 | 0020 | 0/2/7 |
| 0007 | 1/2/0 | 0014 | 0/0/0 | 0021 | 1/1/2 |

The errors are one and the same: no `---` between message and diff. The rest is mostly undocumented compatibles, long lines in messages and Kconfig entries without help.

| echo64 driver | E/W/C | echo64 driver | E/W/C |
|---|---|---|---|
| `ak5704.c` | 7/4/3 | `leds-aw210xx.c` | 0/3/1 |
| `ak5704.h` | 0/0/2 | `leds-is31fl3246.c` | 0/2/1 |
| `cannoli-board-probe.c` | 0/2/3 | `mendocino.c` | 0/1/2 |
| `clk-mt8519.c` | 0/3/53 | `mt6395-regulator.c` | 0/1/2 |
| `clk-mt8519-imp_iic_wrap_ao.c` | 0/1/3 | `mt8519-afe-common.h` | 0/0/3 |
| `clk-mt8519-imp_iic_wrap_peri.c` | 0/1/2 | `mt8519-afe-pcm.c` | 0/4/209 |
| `clk-mt8519-pericfg.c` | 0/1/0 | `mt8519-reg.h` | 0/0/1 |
| `es7243l.c` | 0/3/0 | `pinctrl-mt8519.c` | 0/1/5 |
| `gpio-amzncpld.c` | 0/4/0 | `pinctrl-mtk-mt8519.h` | 0/0/114 |

The other driver files are clean. Device tree files: `mt8519.dtsi` 0/24/2, `mt8519-amazon-common.dtsi` 0/1/8, `mt8519-amazon-cannoli.dts` 0/9/26, `-ro.dts` 0/2/1 (0/3/1 before), `-ram.dts` 0/1/0 (SPDX); the ADSP include and both DTS patches are clean. What is left is undocumented compatibles and lines over 100 columns.

## Binding schema coverage

The compiled trees of the baseline and all branches together use 66 compatibles. The PWM node is in none of them, because Cannoli deletes it.

- **Without any binding, 23:** `amazon,cannoli`, `mediatek,mt8519`, `amazon,cannoli-board`, `opendot,bootstate`, `amzn,cpld45575`, `akm,ak5704`, `ams,tsl2540`, `issi,is31fl3246`, `mediatek,mt6395-regulator`, and `mediatek,mt8519-` with `afe-pcm`, `apmixedsys`, `i2c`, `imp_iic_wrap_ao`, `imp_iic_wrap_peri`, `infracfg_ao`, `mendocino`, `mmc`, `pericfg`, `pinctrl`, `power-controller`, `snand`, `thermal`, `topckgen`.
- **Only the fallback is documented, 6:** `mediatek,mt8519-` with `wdt`, `uart`, `tphy`, `mtu3`, `ecc`, `auxadc`.
- **Documented by a branch:** `mediatek,mt8519-adsp` (0031), `mediatek,mt8519-adsp-mbox` (0033).
- **Documented in mainline** and used by the branches: `st,lis2dh12-accel`, `st,lis2dw12`, `gpio-mux`, `io-channel-mux`, `murata,ncp03wf104`, and the `adi,dmon-*` properties.
- **Vendor prefixes to add:** `amzn` (or rename to `amazon`), `akm`, `opendot`; `echo64` is used as a property prefix.
- **40 properties without a schema,** among them `echo64,install-mode`, `issi,led-module`, `rgb-map`, `opendot,*`, `mediatek,enable-multi-user`, `mediatek,force-vbus`, `mediatek,topckgen-regmap` and the `mediatek,etdm*` family.

The 82 remaining `dt-validate` messages: 24 for the LED modules, 21 for `sound`, 12 for the audio front end, 7 for `cannoli-board`, 2 for `echo64,install-mode` in `chosen`, 16 single ones (the six fallbacks above, `mediatek,force-vbus`, the ECC clock names, MT6395, `syscon` nodes, `#sound-dai-cells` of two codecs, `adc-num`). They were there before, and each goes away only with a binding. By branch: ADSP 82, speaker 82, accelerometer with room temperature 84 (two `accel-*` handles in `cannoli-board`).

Where an entry for the MT8519 belongs, under `Documentation/devicetree/bindings/`: `arm/mediatek.yaml`, `clock/mediatek,{topckgen,infracfg,apmixedsys,pericfg}.yaml`, `power/mediatek,power-controller.yaml`, `i2c/i2c-mt65xx.yaml`, `mmc/mtk-sd.yaml`, `spi/mediatek,spi-mtk-snfi.yaml`, `mtd/mediatek,nand-ecc-engine.yaml`, `thermal/mediatek,thermal.yaml`, `usb/mediatek,mtu3.yaml`, `phy/mediatek,tphy.yaml`, `serial/mediatek,uart.yaml`, `watchdog/mediatek,mtk-wdt.yaml`, `iio/adc/mediatek,mt2701-auxadc.yaml`, `pwm/mediatek,mt2712-pwm.yaml`, `sound/ti,tlv320adcx140.yaml`, `sound/ti,tas5805m.yaml`. New files: pin control, the audio front end and card, AK5704, TSL2540, IS31FL3246, MT6395 and the CPLD.

## Licences and sign-off

- Every driver, header, new file and device tree source has an SPDX line, with two exceptions: `drivers/leds/README.md`, a text file, and `-ram.dts` of `ota-nand-write`.
- Identifiers in use: `GPL-2.0-only`, `GPL-2.0`, `GPL-2.0-or-later` (`tsl2540.c`), `(GPL-2.0 OR MIT)` (`mt8519-power.h`). Bindings `0031` and `0033` follow the licence of their directory.
- `es7243l.c` and `leds-aw210xx.c` carry no copyright or author.
- **There is no `Signed-off-by:` line in any OpenDot patch (`0001`–`0033`), DTS patch, device tree file or commit of these branches.** None was added.
- Four lines with that tag exist in the repository, from the echo64 author in echo64's own patches `0017`, `0018`, `0019` and `0020`. They came with the files, are that author's statement and stay.

## Maintainers and lists

From `scripts/get_maintainer.pl` in 6.12.120. Run it again on the final patch, mainline moves. Every submission also goes to `linux-kernel@vger.kernel.org`. **MediaTek** means Matthias Brugger, AngeloGioacchino Del Regno, `linux-arm-kernel@lists.infradead.org` and `linux-mediatek@lists.infradead.org`. **ASoC** means Mark Brown, Liam Girdwood, Jaroslav Kysela, Takashi Iwai and `linux-sound@vger.kernel.org`. **DT** means Rob Herring, Krzysztof Kozlowski, Conor Dooley and `devicetree@vger.kernel.org`, and is added to every binding and device tree change.

| Area | Patches | To |
|---|---|---|
| MAX98396 | 0006, 0007, 0009, 0010, 0012, 0020, 0022 | ASoC |
| MT8519 audio | 0002, 0008, 0011, 0021 | ASoC, MediaTek |
| TLV320ADCx140, TAS5805M | echo64 0017, 0018, 0020 | ASoC; for the first two also Shenghao Ding, Kevin Lu, Baojun Xu (TI) |
| AUXADC | 0023, 0024 | Jonathan Cameron, Lars-Peter Clausen, `linux-iio@vger.kernel.org`, MediaTek |
| TSL2540 | 0015, echo64 0013 | Jonathan Cameron, Lars-Peter Clausen, `linux-iio@vger.kernel.org` |
| Thermal | 0016, echo64 0010 | Rafael J. Wysocki, Daniel Lezcano, Zhang Rui, Lukasz Luba, `linux-pm@vger.kernel.org`, MediaTek |
| Power domains | 0026, echo64 0003 | Ulf Hansson, `linux-pm@vger.kernel.org`, MediaTek |
| Bus protection | echo64 0002 | MediaTek |
| LEDs | 0013, 0014 | Lee Jones, Pavel Machek, `linux-leds@vger.kernel.org` |
| CPLD GPIO | 0003, 0004, 0005, 0017 | Linus Walleij, Bartosz Golaszewski, `linux-gpio@vger.kernel.org` |
| ADSP | 0030, 0032 | Bjorn Andersson, Mathieu Poirier, `linux-remoteproc@vger.kernel.org`, MediaTek |
| ADSP binding | 0031 | the same and DT |
| Mailbox binding | 0033 | Jassi Brar, Allen-KH Cheng, DT, MediaTek |
| UBI | 0018 | Richard Weinberger, Zhihao Cheng, Miquel Raynal, Vignesh Raghavendra, `linux-mtd@lists.infradead.org` |
| misc | 0001, echo64 0014 | Arnd Bergmann, Greg Kroah-Hartman, Derek Kiernan, Dragan Cvetic |
| misc, board probe | 0025 | Arnd Bergmann, Greg Kroah-Hartman |
| USB mtu3 | echo64 0001 | Chunfeng Yun, Greg Kroah-Hartman, `linux-usb@vger.kernel.org`, MediaTek |
| I²C | echo64 0004 | Qii Wang, Andi Shyti, `linux-i2c@vger.kernel.org`, MediaTek |
| MMC | echo64 0005 | Chaotian Jing, Ulf Hansson, `linux-mmc@vger.kernel.org`, MediaTek |
| MMC power sequence | echo64 0015 | Ulf Hansson, `linux-mmc@vger.kernel.org` |
| arm64 | echo64 0006 | Catalin Marinas, Will Deacon, `linux-arm-kernel@lists.infradead.org` |
| SPI-NAND | echo64 0007, 0011 | Mark Brown, `linux-spi@vger.kernel.org`, MediaTek; for 0011 also the MTD maintainers |
| Wi-Fi | echo64 0008, 0009, 0021 | Felix Fietkau, Lorenzo Bianconi, Ryder Lee, Shayne Chen, Sean Wang, Kalle Valo, `linux-wireless@vger.kernel.org`, MediaTek |
| Bluetooth | echo64 0012 | Marcel Holtmann, Luiz Augusto von Dentz, `linux-bluetooth@vger.kernel.org`, MediaTek |
| PWM | echo64 0019 | Uwe Kleine-König, `linux-pwm@vger.kernel.org`, MediaTek |
| Clocks, pin control | echo64 0016 and the drivers | Michael Turquette, Stephen Boyd, `linux-clk@vger.kernel.org`; Sean Wang, Linus Walleij, `linux-gpio@vger.kernel.org`; MediaTek |

Order for a submission: 0022 and 0023 as single fixes, 0024; bindings, clocks, pin control and power domains of the SoC; a minimal device tree with UART; then one series per subsystem, bindings first (`0033`, `0031` before `0030`).

## Rows for `docs/upstream.md`

`docs/upstream.md` on this branch has the rows for `0001`–`0017`, `0023`, `0026` and the changed device tree. These are for the branches that are not merged yet. Links are relative to `docs/`. Copy a row in the change that brings the patch.

### `ota-nand-write`

The second row replaces the row "Adapted: the stage-1 sequence".

```markdown
| Linux `v6.12.120`, `drivers/mtd/ubi/` and `drivers/mtd/mtdchar.c` | [Patch 0018](../buildroot/patches/linux/0018-mtd-ubi-opendot-slot-write-guard.patch) adds `CONFIG_MTD_UBI_OPENDOT_GUARD`: UBI volume writes only as atomic changes of the first two LEBs of `cache` and, after a committed boot, to the boot and system volumes of the slot that is not running; wear levelling and scrubbing leave the volume table and the volumes that the loaders before U-Boot read, and those nothing in Linux refreshes, in place; no changes of the volume table, no further attach or detach from user space, no writable MTD character device. | GPL-2.0-only for the new file; the changed files keep their GPL-2.0-or-later | [Writes to NAND](buildroot.md#writes-to-nand), `tools/ubi-guard-qemu/` | no (OpenDot-specific) |
| echo64 (same commit) | Adapted: the stage-1 sequence of `scripts/stage1-init.sh` (`ubiattach`, `ubiblock`, SquashFS under a tmpfs overlay, copying settings from `userdata`, `switch_root`) rewritten as `stage1/init` with a UBI attach that is read-only or under the write guard of patch `0018`, a read-only `userdata`, `system_<slot>` from `/chosen/opendot,slot` checked against a length and SHA-256 built into the initramfs, and a reset instead of the USB rescue shell; the safety checks of `scripts/build-boot-fit.sh` (`ubi0` geometry, read-only partitions, kernel options, an initramfs that needs only musl) in `post-image.sh` and `stage1/assemble.sh`; the MT7663 firmware set in the initramfs | GPL-2.0-only | `buildroot/board/cannoli/` | not needed |
```

### `speaker-output`

```markdown
| Linux `v6.12.120`, `sound/soc/codecs/max98396.c` | [Patch 0020](../buildroot/patches/linux/0020-asoc-max98396-add-speaker-fault-interface.patch) adds sysfs files for the latched fault, a manual silence through the reset line and I²C, and the supply and temperature the amplifier measures, on Cannoli only. It prints the raw and latched interrupt registers when the monitor trips. | GPL-2.0-only, Analog Devices Inc. | [Speaker faults](amp-probe.md#speaker-faults-and-manual-silence) | no (OpenDot-specific) |
| Linux `v6.12.120`, `sound/soc/codecs/max98396.c` | **Upstream bug, fixed by [patch 0022](../buildroot/patches/linux/0022-asoc-max98396-fix-data-monitor-threshold.patch):** `max98396_probe()` writes the magnitude threshold of the data monitor with the mask of the stuck threshold, so the magnitude is never set and the stuck threshold becomes 0. It also accepts 22 bits where the datasheet has 11. | GPL-2.0-only, Analog Devices Inc. | [Data monitor](amp-probe.md#data-monitor) | no (needs Jakub) |
| echo64 MT8519 machine driver on Linux 6.12.120 | [Patch 0021](../buildroot/patches/linux/0021-asoc-mt8519-speaker-off-at-stream-end.patch) sets `ignore_pmdown_time` on the ETDM back ends, so the amplifier goes off when its stream closes and not 5 s later. | GPL-2.0-only | [End of a stream](amp-probe.md#order-at-the-end-of-a-stream) | no (needs Jakub) |
| [TECHO5](https://github.com/HuskerMinion/techo5) at `fe93be78dcc7d5f240b4f2553d5412c04f3e8233` (`echod/internal/hardware/speaker/paths_cannoli.go`, `paths_cronos.go`) and [TECHO5 Dot](https://github.com/HuskerMinion/techo5-dot) at `4d0e58010b7f758a1484fd92a4f33dae52406eca` (`docs/hardware-cannoli.md`) | Facts, no code or tuning copied: playback device and route of the Echo Dot 5, the amplifier gain in normal use, the measured effect of Safe Mode, a 15 V adapter | MIT | [Speaker evidence](audio.md#evidence) | not needed |
| [echo64](https://github.com/b0bs0n/echo64) at `f42fe4edf980d4a2bbf0dd31d328e5c37efd9f66` (`dsp/alsa/cannoli.conf`, `dsp/cannoli_dsp.c`) | Facts, no code or tuning copied: playback device and format. The equaliser, limiters and thermal limits are not used because they appear to be fitted to Amazon's tuning | GPL-2.0-only | [Speaker evidence](audio.md#evidence) | not needed |
| [MAX98396 datasheet](https://web.archive.org/web/20220317223147id_/https://datasheets.maximintegrated.com/en/ds/MAX98396.pdf) 19-101016 Rev 1 | Facts: limits, level formula, Safe Mode, monitors, ADC scale. The file is not in the repository | Analog Devices, all rights reserved | [Speaker evidence](audio.md#evidence) | not needed |
```

### `room-temperature`

```markdown
| Linux 6.12.120 `drivers/iio/adc/mt6577_auxadc.c` | [Patch 0024](../buildroot/patches/linux/0024-iio-adc-mt6577_auxadc-expose-raw-and-scale.patch) also reports the calibrated sample as `RAW` with a `SCALE` of 1500 mV / 4096. `io-channel-mux` forwards only these two, so a thermistor behind an analog multiplexer had no readable value. `PROCESSED` stays. Needs patch 0023, which keeps the reads away from the thermal controller. | GPL-2.0-only | [Room temperature](room-temperature.md) | no (needs Jakub) |
| [echo64](https://github.com/b0bs0n/echo64) at `c5a3c40e50f50790cf8690796d0ffc564b021ea9` | `mt8519-amazon-cannoli.dts` gains the five board thermistors: a `gpio-mux`, two `io-channel-mux` nodes, five `murata,ncp03wf104` nodes and their thermal zones without trips | GPL-2.0-only | [Room temperature](room-temperature.md) | no (needs Jakub) |
```

### `accelerometer`

```markdown
| echo64 `drivers/misc/cannoli-board-probe.c` on Linux 6.12.120 | [Patch 0025](../buildroot/patches/linux/0025-misc-cannoli-board-probe-detect-the-accelerometer.patch) reads `WHO_AM_I` at `0x19` on `i2c2` and enables the matching node, LIS2DH12 or LIS2DW12. Any failure counts as a missing optional part. The sensors use the unchanged mainline drivers. | GPL-2.0-only | [Accelerometer](accelerometer.md) | no (OpenDot-specific) |
| [echo64](https://github.com/b0bs0n/echo64) at `c5a3c40e50f50790cf8690796d0ffc564b021ea9` | `mt8519-amazon-cannoli.dts` gains `i2c2` with its pins, two disabled accelerometer nodes at `0x19`, and aliases that keep the numbers of the other I²C buses | GPL-2.0-only | [Accelerometer](accelerometer.md) | no (needs Jakub) |
```

### `mt8519-hifi4-adsp`

```markdown
| MediaTek/Amazon `hifi5_v1` DSP driver and device tree in `Echo_Dot_5th_Gen_src-6.5.7.1` | [Patch 0030](../buildroot/patches/linux/0030-adsp-mediatek-add-mt8519-hifi4.patch) adds a remoteproc driver for the audio DSP of the MT8519. The register sequence for reset, boot vector, mailbox remap and shutdown comes from the vendor driver, the structure follows the MT8186 SOF code of mainline. Off in the image and never run on hardware. | GPL-2.0 | [ADSP](mt8519-hifi4-adsp.md) | no (needs Jakub) |
| Linux 6.12.120 `Documentation/devicetree/bindings/` | Patches [0031](../buildroot/patches/linux/0031-dt-bindings-mt8519-adsp.patch) and [0033](../buildroot/patches/linux/0033-dt-bindings-mt8519-adsp-mailbox.patch) describe `mediatek,mt8519-adsp` and add `mediatek,mt8519-adsp-mbox` with the MT8186 as fallback. Register layout and clocks come from the same vendor source. | GPL-2.0-only OR BSD-2-Clause | [ADSP](mt8519-hifi4-adsp.md) | no (needs Jakub) |
| OpenDot ADSP driver of patch 0030 | [Patch 0032](../buildroot/patches/linux/0032-remoteproc-mt8519-adsp-diagnostics.patch) adds debugfs files that exercise the firmware protocol while the DSP runs. | GPL-2.0-only | [ADSP](mt8519-hifi4-adsp.md) | no (OpenDot-specific) |
```
